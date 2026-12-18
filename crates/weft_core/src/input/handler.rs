use std::io::Write;

use super::keys::{KeyCode, Modifiers};
use super::mouse::{MouseAction, MouseButton, MouseProtocol};

/// Encodes keyboard input into VT escape sequences for the PTY.
pub struct InputHandler {
    /// Whether to use application cursor key mode (DECCKM).
    /// When true, arrow keys send SS3 sequences (ESC O A/B/C/D).
    /// When false, arrow keys send CSI sequences (ESC [ A/B/C/D).
    pub app_cursor_keys: bool,
    /// Current mouse protocol mode.
    pub mouse_protocol: MouseProtocol,
    /// v1.0 fix: SGR-1006 encoding flag (CSI ?1006h). When true, mouse/scroll
    /// events use the SGR format; when false, the legacy `\x1b[M...` format.
    /// Synced from `Terminal.sgr_mouse` alongside `mouse_protocol`.
    pub sgr_mouse: bool,
    /// Mouse coordinate origin (0 or 1 based, SGR uses 1-based).
    mouse_coord_base: u8,
    /// v1.11.4 (PLAN_v1114 §2.1): kitty keyboard-protocol flags for the
    /// ACTIVE screen, synced from `Terminal::keyboard_protocol_flags()` on
    /// every key event (DECCKM precedent). 0 = protocol off → the legacy
    /// byte stream, untouched.
    pub kitty_flags: u8,
    /// v1.11.4 (PLAN_v1114 §2.2): class of the current winit key event;
    /// drives the `:N` event sub-segment when 0b10 is negotiated.
    pub kitty_event_kind: super::kitty::KittyEventKind,
    /// v1.16.0 (PLAN_v1160 §5): Flag 4 (ReportAlternateKeys) shifted
    /// source — the layout text's first char while Shift is down, fed by
    /// the app layer (`forward_key_to_pty`); `None` = no shifted knowledge
    /// (synthetic/test paths), which simply omits the sub-segment (spec:
    /// alternates are per-key optional). Precedent: `kitty_event_kind`.
    pub kitty_shifted: Option<char>,
}

impl InputHandler {
    pub fn new() -> Self {
        Self {
            app_cursor_keys: false,
            mouse_protocol: MouseProtocol::Off,
            sgr_mouse: false,
            mouse_coord_base: 1, // SGR uses 1-based
            kitty_flags: 0,
            kitty_event_kind: super::kitty::KittyEventKind::Press,
            kitty_shifted: None,
        }
    }

    /// Encode a key event into bytes to send to the PTY (no layout text).
    pub fn encode_key(&self, key: KeyCode, mods: Modifiers) -> Vec<u8> {
        self.encode_key_text(key, mods, None)
    }

    /// v1.11.4 (PLAN_v1114 §2.1): the single encoding choke point — the
    /// kitty keyboard-protocol branch runs first (whenever the app
    /// negotiated flags) and is given winit's layout text (raw-text rows at
    /// L1, associated-text segment at L5). Keys the kitty branch doesn't
    /// claim (C0 Ctrl+letter, L1/L2 arrows, plain Enter/Tab/BS …) fall back
    /// to the legacy encoders, so `flags == 0` output is byte-for-byte the
    /// pre-v1.11.4 stream (legacy-twin invariance, PLAN_v1114 §4.5).
    pub fn encode_key_text(&self, key: KeyCode, mods: Modifiers, text: Option<&str>) -> Vec<u8> {
        if self.kitty_flags != 0 {
            if let Some(bytes) = super::kitty::encode_kitty_key_shifted(
                self.kitty_flags,
                self.kitty_event_kind,
                key,
                mods,
                text,
                self.kitty_shifted,
            ) {
                return bytes;
            }
        }
        self.encode_legacy(key, mods)
    }

    /// The pre-v1.11.4 key encoder (VT100/VT220 sequences).
    fn encode_legacy(&self, key: KeyCode, mods: Modifiers) -> Vec<u8> {
        match key {
            KeyCode::Char(c) => self.encode_char(c, mods),
            KeyCode::Enter => self.encode_enter(mods),
            KeyCode::Backspace => self.encode_backspace(mods),
            KeyCode::Tab => self.encode_tab(mods),
            KeyCode::Escape => vec![0x1B],
            KeyCode::Up => self.encode_arrow('A', mods),
            KeyCode::Down => self.encode_arrow('B', mods),
            KeyCode::Right => self.encode_arrow('C', mods),
            KeyCode::Left => self.encode_arrow('D', mods),
            KeyCode::Home => self.encode_home(mods),
            KeyCode::End => self.encode_end(mods),
            // v1.11.13 (PLAN_v11113 §M3): PageUp/PageDown were the last
            // encoders ignoring mods and emitted the ConEmu-legacy bare
            // `CSI H` / `CSI I` — xterm terminfo khome=\E[H made vim/less
            // read PageUp as Home. Standard xterm family sends `CSI 5~` /
            // `CSI 6~`; mods ride the shared helper (`CSI 5;2~`).
            KeyCode::PageUp => self.encode_csi_tilde_or_mod(5, mods),
            KeyCode::PageDown => self.encode_csi_tilde_or_mod(6, mods),
            KeyCode::Delete => self.encode_delete(mods),
            KeyCode::Insert => self.encode_insert(mods),
            KeyCode::F(n) => self.encode_function_key(n, mods),
            KeyCode::Numpad(c) => vec![c as u8],
        }
    }

    /// Encode a mouse event.
    /// Returns bytes to send to PTY, or None if mouse protocol is off or the
    /// event isn't reportable in the current mode.
    ///
    /// v1.0 fix: emit the format the app actually requested. `sgr_mouse`
    /// (CSI ?1006h) selects `\x1b[<Pb;Px;Py M/m`; otherwise the legacy
    /// `\x1b[M` + 3 encoded chars (button, x, y, each +32) is used. Sending
    /// SGR format to an app that enabled only 1000 left the bytes
    /// un-parseable → leftover leaked as visible text (vim `~@k`) and put
    /// the app into a broken state where subsequent keys stopped working.
    ///
    /// v1.20.12 (round-0 R0-4): the format-dependent serialization tail now
    /// lives in `encode_mouse_report`; button-less motion (hover) is encoded
    /// by `encode_mouse_hover`.
    pub fn encode_mouse(
        &self,
        button: MouseButton,
        action: MouseAction,
        col: usize,
        row: usize,
        mods: Modifiers,
    ) -> Option<Vec<u8>> {
        if self.mouse_protocol == MouseProtocol::Off {
            return None;
        }

        let btn_code = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        };
        let pb = self.encode_mouse_button(btn_code, action, mods);

        // Motion is only reported in ButtonEvent/AnyEvent modes (SGR and
        // legacy alike).
        if action == MouseAction::Move
            && !matches!(
                self.mouse_protocol,
                MouseProtocol::ButtonEvent | MouseProtocol::AnyEvent
            )
        {
            return None;
        }

        self.encode_mouse_report(pb, action == MouseAction::Release, col, row)
    }

    /// v1.20.12 (round-0 R0-4): encode button-less motion — the pointer
    /// moved with NO button held. Button code 3 = "none"; `| 32` = motion
    /// (`pb = 35`). Only `AnyEvent` (DECSET 1003) asks for these reports;
    /// `ButtonEvent` (1002) is drag-only, so hover is silent there.
    pub fn encode_mouse_hover(&self, col: usize, row: usize, mods: Modifiers) -> Option<Vec<u8>> {
        if self.mouse_protocol != MouseProtocol::AnyEvent {
            return None;
        }
        let pb = self.encode_mouse_button(3, MouseAction::Move, mods);
        self.encode_mouse_report(pb, false, col, row)
    }

    /// Serialize one mouse report with an already-composed button code.
    /// SGR: `CSI <pb;px;py` + `M` (press/motion) or `m` (release). Legacy:
    /// `CSI M` + 3 bytes each +32 — no release event, and coordinates past
    /// 223 cannot be encoded (dropped rather than sent corrupt).
    fn encode_mouse_report(
        &self,
        pb: u32,
        release: bool,
        col: usize,
        row: usize,
    ) -> Option<Vec<u8>> {
        let px = col + self.mouse_coord_base as usize;
        let py = row + self.mouse_coord_base as usize;
        if self.sgr_mouse {
            let suffix = if release { 'm' } else { 'M' };
            let mut buf = Vec::with_capacity(16);
            let _ = write!(buf, "\x1b[<{pb};{px};{py}{suffix}"); // Vec 写入不会失败
            Some(buf)
        } else {
            if release {
                return None;
            }
            if px > 223 || py > 223 {
                return None;
            }
            let mut buf = Vec::with_capacity(6);
            buf.extend_from_slice(b"\x1b[M");
            buf.push((pb as u8).wrapping_add(32));
            buf.push((px as u8).wrapping_add(32));
            buf.push((py as u8).wrapping_add(32));
            Some(buf)
        }
    }

    /// Build the SGR/legacy mouse button code from the logical button +
    /// modifiers + motion flag.
    fn encode_mouse_button(&self, btn_code: u32, action: MouseAction, mods: Modifiers) -> u32 {
        let mut pb = btn_code;
        if mods.contains(Modifiers::SHIFT) {
            pb |= 4;
        }
        if mods.contains(Modifiers::ALT) {
            pb |= 8;
        }
        if mods.contains(Modifiers::CONTROL) {
            pb |= 16;
        }
        if action == MouseAction::Move {
            pb |= 32;
        }
        pb
    }

    /// Set the mouse protocol mode (from DEC private mode sequences).
    pub fn set_mouse_protocol(&mut self, mode: MouseProtocol) {
        self.mouse_protocol = mode;
    }

    /// Handle DEC private mode set/reset for mouse protocols.
    /// Returns true if the mode was handled.
    pub fn handle_mouse_mode(&mut self, mode: u16, set: bool) -> bool {
        let new_mode = if set {
            match mode {
                9 => Some(MouseProtocol::X10),
                1000 => Some(MouseProtocol::Normal),
                1002 => Some(MouseProtocol::ButtonEvent),
                1003 => Some(MouseProtocol::AnyEvent),
                _ => None,
            }
        } else {
            // Resetting any mouse mode turns it off
            match mode {
                9 | 1000 | 1002 | 1003 => Some(MouseProtocol::Off),
                _ => None,
            }
        };

        if let Some(m) = new_mode {
            self.mouse_protocol = m;
            true
        } else {
            false
        }
    }

    /// Encode scroll wheel events.
    /// Encode a scroll-wheel event. Wheel is button 4 (up) / 5 (down), encoded
    /// as button codes 64/65 (bit 6 = wheel) in the mouse report.
    ///
    /// v1.0 fix: format-aware (SGR when `sgr_mouse`, legacy otherwise) — see
    /// `encode_mouse`. A wheel event is always a "press" (no release), so the
    /// legacy path emits one `CSI M` report with button 64/65.
    pub fn encode_scroll(
        &self,
        up: bool,
        col: usize,
        row: usize,
        mods: Modifiers,
    ) -> Option<Vec<u8>> {
        if self.mouse_protocol == MouseProtocol::Off {
            return None;
        }

        // Scroll wheel: bit 6 set, +1 for down.
        let btn_code = if up { 64 } else { 65 };
        let pb = self.encode_mouse_button(btn_code, MouseAction::Press, mods);

        let px = col + self.mouse_coord_base as usize;
        let py = row + self.mouse_coord_base as usize;

        if self.sgr_mouse {
            let mut buf = Vec::with_capacity(16);
            let _ = write!(buf, "\x1b[<{pb};{px};{py}M"); // Vec 写入不会失败
            Some(buf)
        } else {
            // Legacy: coords > 223 can't be encoded — drop.
            if px > 223 || py > 223 {
                return None;
            }
            let mut buf = Vec::with_capacity(6);
            buf.extend_from_slice(b"\x1b[M");
            buf.push((pb as u8).wrapping_add(32));
            buf.push((px as u8).wrapping_add(32));
            buf.push((py as u8).wrapping_add(32));
            Some(buf)
        }
    }

    fn encode_char(&self, c: char, mods: Modifiers) -> Vec<u8> {
        // Ctrl+A through Ctrl+Z → 0x01 through 0x1A
        if mods.contains(Modifiers::CONTROL) {
            if let Some(byte) = Self::ctrl_char_for(c) {
                return vec![byte];
            }
        }

        // Alt+key → ESC followed by the key
        if mods.contains(Modifiers::ALT) {
            let mut buf = vec![0x1B];
            let mut char_buf = [0u8; 4];
            let s = c.encode_utf8(&mut char_buf);
            buf.extend_from_slice(s.as_bytes());
            return buf;
        }

        // Normal printable character
        let mut char_buf = [0u8; 4];
        let s = if mods.contains(Modifiers::SHIFT) {
            let shifted = match c {
                c if c.is_ascii_lowercase() => Some(c.to_ascii_uppercase()),
                // US keyboard shifted symbols (Shift only changes case for letters
                // otherwise — without this map, Shift+`/4/- etc. emit the base char).
                '`' => Some('~'),
                '1' => Some('!'),
                '2' => Some('@'),
                '3' => Some('#'),
                '4' => Some('$'),
                '5' => Some('%'),
                '6' => Some('^'),
                '7' => Some('&'),
                '8' => Some('*'),
                '9' => Some('('),
                '0' => Some(')'),
                '-' => Some('_'),
                '=' => Some('+'),
                '[' => Some('{'),
                ']' => Some('}'),
                '\\' => Some('|'),
                ';' => Some(':'),
                '\'' => Some('"'),
                ',' => Some('<'),
                '.' => Some('>'),
                '/' => Some('?'),
                _ => None,
            };
            match shifted {
                Some(sc) => sc.encode_utf8(&mut char_buf),
                None => c.encode_utf8(&mut char_buf),
            }
        } else {
            c.encode_utf8(&mut char_buf)
        };
        s.as_bytes().to_vec()
    }

    /// v1.11.4 (PLAN_v1114 §2.3): the C0-mappable character table, shared
    /// with the kitty encoder — Ctrl+letters/`[]\^_@` stay C0 at every
    /// protocol level (Weft explicit deviation; module doc in kitty.rs).
    pub(crate) fn ctrl_char_for(c: char) -> Option<u8> {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() {
            Some((c as u8) - b'a' + 1)
        } else {
            // Ctrl+[ → 0x1B, Ctrl+\ → 0x1C, Ctrl+] → 0x1D, Ctrl+^ → 0x1E
            match c {
                '[' => Some(0x1B),
                '\\' => Some(0x1C),
                ']' => Some(0x1D),
                '^' => Some(0x1E),
                '_' => Some(0x1F),
                '@' => Some(0x00),
                _ => None,
            }
        }
    }

    fn encode_enter(&self, mods: Modifiers) -> Vec<u8> {
        if mods.contains(Modifiers::ALT) {
            vec![0x1B, b'\r']
        } else {
            vec![b'\r']
        }
    }

    fn encode_backspace(&self, mods: Modifiers) -> Vec<u8> {
        if mods.contains(Modifiers::ALT) {
            vec![0x1B, 0x7F]
        } else {
            vec![0x7F]
        }
    }

    fn encode_tab(&self, mods: Modifiers) -> Vec<u8> {
        if mods.contains(Modifiers::SHIFT) {
            b"\x1b[Z".to_vec()
        } else if mods.contains(Modifiers::ALT) {
            vec![0x1B, b'\t']
        } else {
            vec![b'\t']
        }
    }

    /// Encode arrow keys.
    fn encode_arrow(&self, dir: char, mods: Modifiers) -> Vec<u8> {
        let has_mods = mods.intersects(Modifiers::SHIFT | Modifiers::ALT | Modifiers::CONTROL);

        if has_mods {
            let mod_code = self.modifier_code(mods);
            self.csi_with_mod(1, dir as u8, mod_code)
        } else if self.app_cursor_keys {
            vec![0x1b, b'O', dir as u8]
        } else {
            vec![0x1b, b'[', dir as u8]
        }
    }

    /// v1.18.8 (PLAN_v1188 §4.5): Home/End were the last encoders emitting
    /// the RXVT-flavoured `CSI 1~` / `CSI 4~`. Standard xterm family sends
    /// `ESC[H` / `ESC[F` (terminfo khome/kend), which is what `sudo su`'s
    /// emacs bindings bind to beginning/end-of-line; mods ride the arrow-key
    /// form `CSI 1;<m>H` / `CSI 1;<m>F`. See the v1.11.13 PageUp note above
    /// for the inverse precedent (`khome=\E[H` mis-reading cut the other way).
    fn encode_home(&self, mods: Modifiers) -> Vec<u8> {
        self.encode_nav_hf(b'H', mods)
    }

    fn encode_end(&self, mods: Modifiers) -> Vec<u8> {
        self.encode_nav_hf(b'F', mods)
    }

    fn encode_nav_hf(&self, final_byte: u8, mods: Modifiers) -> Vec<u8> {
        let has_mods = mods.intersects(Modifiers::SHIFT | Modifiers::ALT | Modifiers::CONTROL);
        if has_mods {
            let m = self.modifier_code(mods);
            self.csi_with_mod(1, final_byte, m)
        } else {
            vec![0x1b, b'[', final_byte]
        }
    }

    fn encode_insert(&self, mods: Modifiers) -> Vec<u8> {
        self.encode_csi_tilde_or_mod(2, mods)
    }

    fn encode_delete(&self, mods: Modifiers) -> Vec<u8> {
        self.encode_csi_tilde_or_mod(3, mods)
    }

    fn encode_function_key(&self, n: u8, mods: Modifiers) -> Vec<u8> {
        let has_mods = mods.intersects(Modifiers::SHIFT | Modifiers::ALT | Modifiers::CONTROL);

        match n {
            // F1–F4: application mode `ESC O P/Q/R/S`, or CSI form with a modifier.
            1..=4 => {
                let final_byte = b'P' + (n - 1);
                if has_mods {
                    let m = self.modifier_code(mods);
                    self.csi_with_mod(1, final_byte, m)
                } else {
                    vec![0x1b, b'O', final_byte]
                }
            }
            // F5–F10 use CSI <code> ~ (codes 15/17/18/19/20/21).
            5..=10 => {
                let codes = [15u8, 17, 18, 19, 20, 21];
                let code = codes[(n - 5) as usize];
                self.csi_tilde(code, mods)
            }
            // F11–F12 use CSI 23/24 ~.
            11..=12 => {
                let code = 23 + (n - 11);
                self.csi_tilde(code, mods)
            }
            _ => Vec::new(),
        }
    }

    fn encode_csi_tilde_or_mod(&self, code: u8, mods: Modifiers) -> Vec<u8> {
        self.csi_tilde(code, mods)
    }

    /// Build `\x1b[<param>;<mod><final>` — used by arrow keys, F1–F4 and
    /// Home/End when a modifier is held. Writes bytes directly instead of
    /// going through `format!`
    /// (no `String` allocation, no formatter machinery).
    fn csi_with_mod(&self, param: u8, final_byte: u8, mod_code: u8) -> Vec<u8> {
        let mut buf = Vec::with_capacity(8);
        let _ = write!(buf, "\x1b[{param};{mod_code}"); // Vec 写入不会失败
        buf.push(final_byte);
        buf
    }

    /// Build `\x1b[<code>;<m>~` (modifier held) or `\x1b[<code>~`.
    fn csi_tilde(&self, code: u8, mods: Modifiers) -> Vec<u8> {
        let has_mods = mods.intersects(Modifiers::SHIFT | Modifiers::ALT | Modifiers::CONTROL);
        let mut buf = Vec::with_capacity(8);
        if has_mods {
            let m = self.modifier_code(mods);
            let _ = write!(buf, "\x1b[{code};{m}~"); // Vec 写入不会失败
        } else {
            let _ = write!(buf, "\x1b[{code}~"); // Vec 写入不会失败
        }
        buf
    }

    pub(super) fn modifier_code(&self, mods: Modifiers) -> u8 {
        let shift = mods.contains(Modifiers::SHIFT) as u8;
        let alt = mods.contains(Modifiers::ALT) as u8;
        let ctrl = mods.contains(Modifiers::CONTROL) as u8;
        match (shift, alt, ctrl) {
            (0, 0, 0) => 1,
            (1, 0, 0) => 2,
            (0, 1, 0) => 3,
            (1, 1, 0) => 4,
            (0, 0, 1) => 5,
            (1, 0, 1) => 6,
            (0, 1, 1) => 7,
            (1, 1, 1) => 8,
            _ => 1,
        }
    }
}

impl Default for InputHandler {
    fn default() -> Self {
        Self::new()
    }
}
