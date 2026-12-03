//! Post-<step> bits.
//!
//! This is mostly running utils to post-process stuff for some kinda
//! installed bit.


// XXX These are _very_ similar and we can probably factor out a lot, but
// there's juuust enough small diffs it'd take some doing to make it
// clean, so for the moment, I'm just letting it all repeat.

use std::process::Command;
use std::io::{stdout, Write as _};
use std::path::Path;


/// Do kldxref's for the kernel
pub(crate) fn kldxref(basedir: &Path) -> Result<(), anyhow::Error>
{
	// f-u.sh also does some conditionalization on this, but heck with
	// it, I'm just gonna do it.
	print!("Running kldxref...  ");
	stdout().flush()?;

	const CMD: &str = "/usr/sbin/kldxref";
	let cret = Command::new(CMD)
			.args([
				"-R".as_ref(), basedir.join("boot").as_os_str(),
			]).status()?;
	match cret.success() {
		true  => println!("Done."),
		false => println!("failed\n{cret:?}\n"),
	}

	Ok(())
}


/// Check if sshd is running, and maybe try restarting it.
pub(crate) fn try_sshd_restart() -> Result<(), anyhow::Error>
{
	// We don't even try if you're not root
	if crate::util::euid() != 0 { return Ok(()) }

	// See if we can see it running
	const SVC: &str = "/usr/sbin/service";
	let cret = Command::new(SVC).args(["sshd", "status"]).status()?;
	if !cret .success() { return Ok(()) }

	// It is, kick it.
	println!("Restarting sshd after upgrade.");

	// If it fails, warn very loudly
	let cret = Command::new(SVC).args(["sshd", "restart"]).status()?;
	match cret.success() {
		true  => println!("  Done."),
		false => eprintln!("\nWARNING WARNING WARNING: restart sshd failed\n\
				{cret:?}\n"),
	}

	// And move on
	Ok(())
}


/// Rehash certs
pub(crate) fn rehash_certs(basedir: &Path) -> Result<(), anyhow::Error>
{
	// certctl isn't quiet
	println!("Rehashing certs...  ");
	//stdout().flush()?;

	const CMD: &str = "/usr/sbin/certctl";
	let cret = Command::new(CMD).arg("rehash")
			.env("DESTDIR", basedir).status()?;
	match cret.success() {
		true  => println!("  Done."),
		false => println!("failed\n{cret:?}\n"),
	}

	Ok(())
}


/// Rebuild passwd db
pub(crate) fn pwd_mkdb(basedir: &Path) -> Result<(), anyhow::Error>
{
	print!("Rebuilding passwd db...  ");
	stdout().flush()?;

	const CMD: &str = "/usr/sbin/pwd_mkdb";
	let cret = Command::new(CMD)
			.args([
				"-d".as_ref(), basedir.join("etc").as_os_str(),
				"-p".as_ref(), basedir.join("etc/master.passwd").as_os_str(),
			]).status()?;
	match cret.success() {
		true  => println!("Done."),
		false => println!("failed\n{cret:?}\n"),
	}

	Ok(())
}


/// Rebuild login.conf db
pub(crate) fn cap_mkdb(basedir: &Path) -> Result<(), anyhow::Error>
{
	print!("Rebuilding login.conf db...  ");
	stdout().flush()?;

	const CMD: &str = "/usr/bin/cap_mkdb";
	let cret = Command::new(CMD)
			.args([
				basedir.join("etc/login.conf"),
			]).status()?;
	match cret.success() {
		true  => println!("Done."),
		false => println!("failed\n{cret:?}\n"),
	}

	Ok(())
}


/// Rebuild man indices.
///
/// As f-u.sh: for each man dir that exists, rebuild unless there's
/// already a mandoc.db that no file in the tree is newer than.  Notably,
/// a missing mandoc.db means we _do_ build one.
pub(crate) fn makewhatis(basedir: &Path) -> Result<(), anyhow::Error>
{
	print!("Rebuilding manpage indices...  ");
	stdout().flush()?;

	const CMD: &str = "/usr/bin/makewhatis";

	for mdstr in ["usr/share/man", "usr/share/openssl/man"]
	{
		let mdir = basedir.join(mdstr);
		if !needs_makewhatis(&mdir) { continue; }

		let cret = Command::new(CMD).arg(mdir).status()?;
		match cret.success() {
			true  => { print!("/{mdstr} "); stdout().flush()?; },
			false => { println!("failed on /{mdstr}:\n{cret:?}\n"); },
		}
	}

	println!("Done.");
	Ok(())
}


/// Does a man dir need its mandoc.db (re)built?  f-u.sh's:
///
///   [ -d $D ] || skip
///   [ -f $D/mandoc.db ] && [ -z "$(find $D -type f -newer $D/mandoc.db)" ] && skip
fn needs_makewhatis(mdir: &Path) -> bool
{
	// symlink_metadata: like find(1), don't follow symlinks.
	let is_dir = std::fs::symlink_metadata(mdir)
			.map(|m| m.is_dir()).unwrap_or(false);
	if !is_dir { return false; }

	let db = mdir.join("mandoc.db");
	let dbtime = match std::fs::symlink_metadata(&db) {
		Ok(m) if m.is_file() => match m.modified() {
			Ok(t) => t,
			Err(_) => return true,
		},
		_ => return true,
	};

	any_file_newer(mdir, dbtime)
}

/// Is any regular file under dir (recursively, not following symlinks)
/// modified more recently than `t`?  Unreadable bits are skipped, as
/// find(1) would just warn about them.
fn any_file_newer(dir: &Path, t: std::time::SystemTime) -> bool
{
	let rd = match std::fs::read_dir(dir) {
		Ok(r) => r,
		Err(_) => return false,
	};
	for ent in rd.flatten()
	{
		let ft = match ent.file_type() { Ok(f) => f, Err(_) => continue };
		if ft.is_dir()
		{
			if any_file_newer(&ent.path(), t) { return true; }
		}
		else if ft.is_file()
		{
			let newer = ent.metadata().and_then(|m| m.modified())
					.map(|m| m > t).unwrap_or(false);
			if newer { return true; }
		}
	}
	false
}


#[cfg(test)]
mod tests
{
	use super::needs_makewhatis;
	use std::time::{Duration, SystemTime};
	use std::fs::{self, File};

	fn touch_at(p: &std::path::Path, t: SystemTime)
	{
		let f = File::create(p).unwrap();
		f.set_modified(t).unwrap();
	}

	#[test]
	fn makewhatis_decision()
	{
		let td = tempfile::tempdir().unwrap();
		let man = td.path().join("man");

		// No dir: nothing to do
		assert!(!needs_makewhatis(&man));

		// Dir, but no mandoc.db: build one (the old code skipped this)
		fs::create_dir_all(man.join("man1")).unwrap();
		let old = SystemTime::now() - Duration::from_secs(3600);
		touch_at(&man.join("man1/ls.1.gz"), old);
		assert!(needs_makewhatis(&man));

		// db newer than everything: skip
		touch_at(&man.join("mandoc.db"), SystemTime::now());
		assert!(!needs_makewhatis(&man));

		// A page updated after the db: rebuild
		touch_at(&man.join("man1/cp.1.gz"),
				SystemTime::now() + Duration::from_secs(60));
		assert!(needs_makewhatis(&man));
	}
}
