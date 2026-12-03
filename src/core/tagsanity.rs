//! Sanity checks on the patchlevel a server's (signed) tag offers.
//!
//! The tag is signed, so a mirror or a MITM can't forge one; but they can
//! replay an old, validly-signed one, holding us at an old patchlevel
//! with known holes.  f-u.sh's fetch_tagsanity() guards against that two
//! ways, and so do we:
//!
//! - Refuse if the server offers a lower patchlevel than we're already
//!   running.
//! - Remember the highest patchlevel we've seen offered for each
//!   release/arch (in the workdir), and refuse to go back below it.
use std::path::{Path, PathBuf};

use crate::info::version::{AVersion, Version};


/// Check the server's offered patchlevel for `rel` (the release we looked
/// it up under) against what we're running and what we've seen before,
/// then record it.
pub(crate) fn check_and_record(server_patch: Option<u32>, rel: &AVersion,
		version: &Version, workdir: &Path) -> Result<(), anyhow::Error>
{
	let arch = crate::info::kernel::arch()?;
	let sfile = state_file(workdir, &arch, rel);

	let last = read_last(&sfile)?;
	let spatch = server_patch.unwrap_or(0);

	if let Err(e) = sanity(spatch, rel, version, last)
	{
		anyhow::bail!("{e}\nCowardly refusing to proceed any further.");
	}

	// Only ever ratchet upward.
	if last.map_or(true, |l| spatch > l)
	{
		write_last(&sfile, spatch)?;
	}
	Ok(())
}


/// The actual checks, sans I/O.
fn sanity(spatch: u32, rel: &AVersion, version: &Version, last: Option<u32>)
		-> Result<(), String>
{
	let relname = |p: u32| crate::info::version::mk_str(&rel.release,
			&rel.reltype, if p == 0 { None } else { Some(p) });

	// What are we running, of this release?  Kernel and userland can be
	// at different patchlevels (and, mid-upgrade, even releases); take
	// the highest patch of either that's on the release in question.
	let running = [&version.kernel, &version.user].into_iter()
		.filter(|v| v.release == rel.release && v.reltype == rel.reltype)
		.map(|v| v.patch.unwrap_or(0))
		.max();

	if let Some(rp) = running
	{
		if spatch < rp
		{
			return Err(format!("Files on mirror ({}) appear older than what \
					we are currently running ({}).", relname(spatch),
					relname(rp)));
		}
	}

	if let Some(lp) = last
	{
		if spatch < lp
		{
			return Err(format!("Files on mirror ({}) are older than the most \
					recently seen updates ({}).", relname(spatch),
					relname(lp)));
		}
	}

	Ok(())
}


fn state_file(workdir: &Path, arch: &str, rel: &AVersion) -> PathBuf
{
	// Release/arch strings are server-validated and filename-safe
	// ("15.1", "RELEASE", "amd64"), but don't let anything odd escape
	// the dir regardless.
	let clean = |s: &str| -> String {
		s.chars().map(|c| match c {
			'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' | '_' => c,
			_ => '_',
		}).collect()
	};
	let name = format!("{}_{}-{}", clean(arch), clean(&rel.release),
			clean(&rel.reltype));
	workdir.join("lasttag").join(name)
}


fn read_last(f: &Path) -> Result<Option<u32>, anyhow::Error>
{
	let s = match std::fs::read_to_string(f) {
		Ok(s) => s,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		Err(e) => anyhow::bail!("Reading {}: {e}", f.display()),
	};
	let p = s.trim().parse::<u32>().map_err(|e| anyhow::anyhow!(
			"Corrupt last-seen patchlevel in {} ({e}); remove it to reset.",
			f.display()))?;
	Ok(Some(p))
}


fn write_last(f: &Path, patch: u32) -> Result<(), anyhow::Error>
{
	use std::io::Write as _;

	let dir = f.parent().expect("state file has a dir");
	if !dir.is_dir()
	{
		use std::os::unix::fs::DirBuilderExt as _;
		std::fs::DirBuilder::new().mode(0o700).create(dir)?;
	}

	// Atomic replace
	let mut tf = tempfile::NamedTempFile::new_in(dir)?;
	writeln!(tf, "{patch}")?;
	tf.as_file().sync_data()?;
	tf.persist(f)?;
	Ok(())
}


#[cfg(test)]
mod tests
{
	use super::*;

	fn av(s: &str) -> AVersion { s.parse().unwrap() }
	fn ver(k: &str, u: &str) -> Version { Version { kernel: av(k), user: av(u) } }

	#[test]
	fn ok_cases()
	{
		let rel = av("15.1-RELEASE");
		let v = ver("15.1-RELEASE-p6", "15.1-RELEASE-p8");
		// Same as running, newer than running, with/without history
		assert!(sanity(8, &rel, &v, None).is_ok());
		assert!(sanity(9, &rel, &v, Some(8)).is_ok());
		assert!(sanity(8, &rel, &v, Some(8)).is_ok());
		// p0 release, nothing installed yet beyond it
		let v0 = ver("15.1-RELEASE", "15.1-RELEASE");
		assert!(sanity(0, &rel, &v0, None).is_ok());
	}

	#[test]
	fn older_than_running()
	{
		// Userland p8 beats kernel p6; server p7 is a rollback
		let rel = av("15.1-RELEASE");
		let v = ver("15.1-RELEASE-p6", "15.1-RELEASE-p8");
		let e = sanity(7, &rel, &v, None).unwrap_err();
		assert!(e.contains("15.1-RELEASE-p7"), "{e}");
		assert!(e.contains("15.1-RELEASE-p8"), "{e}");
	}

	#[test]
	fn replay_of_older_tag()
	{
		// Running p6, server says p7, but we've already seen p8 offered
		let rel = av("15.1-RELEASE");
		let v = ver("15.1-RELEASE-p6", "15.1-RELEASE-p6");
		let e = sanity(7, &rel, &v, Some(8)).unwrap_err();
		assert!(e.contains("most recently seen"), "{e}");
	}

	#[test]
	fn other_release_ignored()
	{
		// Mid-upgrade: kernel is on the new release at p3; checking the
		// old release's tag only compares against the old userland.
		let rel = av("14.3-RELEASE");
		let v = ver("15.1-RELEASE-p3", "14.3-RELEASE-p2");
		assert!(sanity(2, &rel, &v, None).is_ok());
		assert!(sanity(1, &rel, &v, None).is_err());
	}

	#[test]
	fn record_ratchets()
	{
		let td = tempfile::tempdir().unwrap();
		let f = state_file(td.path(), "amd64", &av("15.1-RELEASE"));
		assert_eq!(read_last(&f).unwrap(), None);
		write_last(&f, 8).unwrap();
		assert_eq!(read_last(&f).unwrap(), Some(8));
		assert!(f.ends_with("lasttag/amd64_15.1-RELEASE"));

		std::fs::write(&f, "garbage").unwrap();
		assert!(read_last(&f).is_err());
	}
}
