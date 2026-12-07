//! Bounded stdin-only preview, with no database or HTTP dependencies.
use serde::Deserialize;
use std::io::{self, Read};
use vane_core::organizer::{InputEntry, OrganizerEngine, OrganizerRuleConfig};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    #[serde(default)]
    config: OrganizerRuleConfig,
    entries: Vec<InputEntry>,
    #[serde(default)]
    existing_target_names: Vec<String>,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("sample exceeds 2 MiB".into());
    }
    let sample: Sample = serde_json::from_slice(&bytes).map_err(|_| "sample JSON is invalid")?;
    let preview = OrganizerEngine::new(sample.config)?
        .preview(sample.entries, sample.existing_target_names)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &preview)?;
    Ok(())
}
