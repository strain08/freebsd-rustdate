//! Jail resolution utility

use std::process::Command;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
struct JlsOutput {
	#[serde(rename = "jail-information")]
	jail_information: JailInformation,
}

#[derive(Deserialize)]
struct JailInformation {
	jail: Vec<JailEntry>,
}

#[derive(Deserialize)]
struct JailEntry {
	path: String,
}

/// Resolve a jail name or ID to its root path.
pub(crate) fn resolve_path(jail: &str) -> Result<PathBuf, anyhow::Error> {
	let output = Command::new("jls")
		.args(["--libxo", "json", "-j", jail, "path"])
		.output()?;

	if !output.status.success() {
		anyhow::bail!("jls failed for jail '{}': {}", jail, String::from_utf8_lossy(&output.stderr).trim());
	}

	let jls: JlsOutput = serde_json::from_slice(&output.stdout)
		.map_err(|e| anyhow::anyhow!("Failed to parse jls output: {e}"))?;

	let entry = jls.jail_information.jail.first()
		.ok_or_else(|| anyhow::anyhow!("Jail '{}' not found", jail))?;

	Ok(entry.path.clone().into())
}


#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_parse_jls_json() {
		let data = r#"
{
  "jail-information": {
    "jail": [
      {
        "path": "/zroot/jails/testjail"
      }
    ]
  }
}
"#;
		let jls: JlsOutput = serde_json::from_str(data).unwrap();
		assert_eq!(jls.jail_information.jail[0].path, "/zroot/jails/testjail");
	}
}
