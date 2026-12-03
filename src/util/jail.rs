//! Jail resolution utility

use std::process::Command;
use serde::Deserialize;
use std::path::PathBuf;

// Always use the host's own tools by absolute path; never anything found
// via $PATH or under the jail's root.
const JLS: &str = "/usr/sbin/jls";
const JEXEC: &str = "/usr/sbin/jexec";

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
	// jls's libxo output gives this as a string ("1"); accept a number
	// too in case that ever changes.
	jid: serde_json::Value,
	path: String,
}

fn parse_jid(v: &serde_json::Value) -> Option<i64> {
	match v {
		serde_json::Value::Number(n) => n.as_i64(),
		serde_json::Value::String(s) => s.parse().ok(),
		_ => None,
	}
}


/// What we know about a jail we've been asked to operate on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JailInfo
{
	/// The name or jid the user gave us (for messages)
	pub(crate) name: String,

	/// The jid we resolved it to.  We use this, not the name, for any
	/// later operations, so we keep talking to the same jail.
	pub(crate) jid: i64,

	/// The jail's root path on the host
	pub(crate) path: PathBuf,
}


/// Resolve a jail name or ID to its jid and root path.
pub(crate) fn resolve(jail: &str) -> Result<JailInfo, anyhow::Error> {
	let output = Command::new(JLS)
		.args(["--libxo", "json", "-j", jail, "jid", "path"])
		.output()?;

	if !output.status.success() {
		anyhow::bail!("jls failed for jail '{}': {}", jail, String::from_utf8_lossy(&output.stderr).trim());
	}

	parse_jls(&output.stdout, jail)
}

fn parse_jls(out: &[u8], jail: &str) -> Result<JailInfo, anyhow::Error> {
	let jls: JlsOutput = serde_json::from_slice(out)
		.map_err(|e| anyhow::anyhow!("Failed to parse jls output: {e}"))?;

	let entry = jls.jail_information.jail.first()
		.ok_or_else(|| anyhow::anyhow!("Jail '{}' not found", jail))?;

	let jid = parse_jid(&entry.jid)
		.ok_or_else(|| anyhow::anyhow!("Bad jid in jls output: {}", entry.jid))?;

	Ok(JailInfo {
		name: jail.to_string(),
		jid,
		path: entry.path.clone().into(),
	})
}


/// Get the userland version installed in a jail.
///
/// This runs `freebsd-version -u` _inside_ the jail via jexec(8), the
/// same as `freebsd-update -j` does (via `freebsd-version -j`).  We must
/// never run the jail's `/bin/freebsd-version` directly on the host: it's
/// a file the jail's root user controls, so that would hand them root on
/// the host.
pub(crate) fn userland_version(jid: i64) -> Result<Vec<u8>, anyhow::Error> {
	let jidstr = jid.to_string();
	let output = Command::new(JEXEC)
		.args(["--", &jidstr, "/bin/freebsd-version", "-u"])
		.env_remove("ROOT")
		.output()
		.map_err(|e| anyhow::anyhow!("Running jexec: {e}"))?;

	if !output.status.success() {
		anyhow::bail!("freebsd-version -u in jail {jid} failed: {}",
				String::from_utf8_lossy(&output.stderr).trim());
	}

	Ok(output.stdout)
}


#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_parse_jls_json() {
		let data = br#"
{
  "jail-information": {
    "jail": [
      {
        "jid": 7,
        "path": "/zroot/jails/testjail"
      }
    ]
  }
}
"#;
		let ji = parse_jls(data, "testjail").unwrap();
		assert_eq!(ji.jid, 7);
		assert_eq!(ji.name, "testjail");
		assert_eq!(ji.path, PathBuf::from("/zroot/jails/testjail"));
	}

	#[test]
	fn test_parse_jls_real() {
		// Verbatim from `jls --libxo json -j turn jid path` on 15.1
		let data = br#"{"__version": "2", "jail-information": {"jail": [{"jid":"1","path":"/jj/jails/turn/root"}]}}"#;
		let ji = parse_jls(data, "turn").unwrap();
		assert_eq!(ji.jid, 1);
		assert_eq!(ji.path, PathBuf::from("/jj/jails/turn/root"));
	}

	#[test]
	fn test_parse_jls_empty() {
		let data = br#"{"jail-information": {"jail": []}}"#;
		assert!(parse_jls(data, "nope").is_err());
	}
}
