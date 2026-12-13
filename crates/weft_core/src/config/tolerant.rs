//! v1.20.14 (audit round-1 ①): per-key config tolerance.
//!
//! Before this version one bad key (`[font] size = "big"`) failed the whole
//! parse and the app came up on defaults with nothing on screen. The strict
//! parse still runs first — a valid file pays nothing. Only when it fails do
//! we find the offending keys, drop them, record one diagnostic each, and
//! deserialize the pruned table with the same `Config` derive (every serde
//! attribute, enum fallback and profile rule therefore stays in force).

use toml::Value;

use super::{Config, ConfigDiagnostic};

/// Walks tables two levels deep (`profiles.<name>.<field>`); deeper tables
/// are treated as one leaf, so a bad key inside e.g. `[profiles.work.font]`
/// drops that whole override with a diagnostic naming it.
const MAX_DEPTH: usize = 2;

/// Tolerant parse: prune the keys that cannot fit the `Config` schema and
/// deserialize the remainder with the normal derive. A syntax error stays
/// an error (returned as-is); so does a table that still doesn't fit after
/// pruning (no known combination, kept as today's whole-parse fallback).
pub(crate) fn parse(text: &str) -> Result<(Config, Vec<ConfigDiagnostic>), toml::de::Error> {
    let mut table: toml::Table = text.parse()?; // a syntax error stays an error
    let mut diagnostics = Vec::new();
    prune(&mut table, 0, &mut Vec::new(), &mut diagnostics);
    // Review P3-3 (v1.20.14): if the pruned table STILL doesn't fit (no
    // known combination), this `?` surfaces the serde error of the pruned
    // table, not the original strict error — the wording may reference
    // keys we already dropped. Harmless: it only relabels the kept
    // whole-parse fallback, it doesn't change which files fail.
    let config = Value::Table(table).try_into()?;
    Ok((config, diagnostics))
}

fn prune(
    table: &mut toml::Table,
    depth: usize,
    path: &mut Vec<String>,
    out: &mut Vec<ConfigDiagnostic>,
) {
    // Collect keys first: the loop mutates `table` (pruning below).
    for key in table.keys().cloned().collect::<Vec<_>>() {
        path.push(key.clone());
        let is_table = table.get(&key).is_some_and(Value::is_table);
        if is_table && depth < MAX_DEPTH {
            if let Some(Value::Table(child)) = table.get_mut(&key) {
                prune(child, depth + 1, path, out);
            }
        } else if let Some(value) = table.get(&key) {
            if let Err(err) = parse_isolated(path, value) {
                table.remove(&key);
                out.push(ConfigDiagnostic::InvalidKey {
                    key: path.join("."),
                    // "invalid type: string \"big\", expected f32" — the tail
                    // (or the `expected one of …` variant list) is noise on
                    // a badge.
                    message: err
                        .to_string()
                        .split(", expected")
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                });
            }
        }
        path.pop();
    }
}

/// Deserialize `{ a: { b: { <leaf>: value } } }` — nothing but the path.
/// The leaf sits under its OWN key inside the innermost table.
fn parse_isolated(path: &[String], value: &Value) -> Result<Config, toml::de::Error> {
    let (leaf, parents) = path.split_last().expect("path is never empty");
    let mut isolated = Value::Table([(leaf.clone(), value.clone())].into_iter().collect());
    for key in parents.iter().rev() {
        isolated = Value::Table([(key.clone(), isolated)].into_iter().collect());
    }
    isolated.try_into()
}
