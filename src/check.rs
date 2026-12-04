//! Various runtime checks of things
use crate::config::Config;


/*
 * Many of these are simple "This is OK, or we know an error"
 */
pub(crate) fn servername(conf: &Config) -> Result<(), String>
{
	match conf.servername.len() {
		0 => Err("No server name given".to_string()),
		_ => Ok(()),
	}
}

pub(crate) fn keyprint(conf: &Config) -> Result<(), String>
{
	match conf.keyprint.len() {
		0 => Err("No key fingerprint given".to_string()),
		64 => {
			match conf.keyprint.chars().any(|c| !c.is_ascii_hexdigit()) {
				true => Err("Invalid KeyPrint given in config file \
							(not hex string)".to_string()),
				false => Ok(()),
			}
		},
		_ => Err("Invalid KeyPrint given in config file (bad length)".to_string()),
	}
}

pub(crate) fn workdir(conf: &Config) -> Result<(), String>
{
	let wd = conf.workdir();

	if !wd.is_dir()
	{
		Err(format!("No such working directory {}", wd.display()))?
	}

	// libc::access is a thing, but it's a little gross...   assume we're
	// root for now and worry about when we're not later.

	Ok(())
}

pub(crate) fn basedir(conf: &Config) -> Result<(), String>
{
	let bd = conf.basedir();

	if !bd.is_dir()
	{
		Err(format!("No such base directory {}", bd.display()))?
	}

	// x-ref workdir() about perms

	Ok(())
}



/*
 * Securelevel.  Above 0, system immutable flags (schg) can't be cleared
 * or set, so an install would fail partway through.  freebsd-update.sh
 * refuses up front; so do we.
 */
pub(crate) fn securelevel() -> Result<(), String>
{
	let lvl = crate::info::kernel::securelevel().map_err(|e| e.to_string())?;
	securelevel_ok(lvl)
}

fn securelevel_ok(lvl: i32) -> Result<(), String>
{
	match lvl > 0 {
		true  => Err(format!("Updates cannot be installed when the system \
				securelevel is greater than zero (it is {lvl}).")),
		false => Ok(()),
	}
}



/*
 * Packaged base.  freebsd-update.sh refuses to touch a system whose base
 * is managed by pkg(8) ("pkgbase"); overwriting pkg-owned files behind
 * its back leaves the package database lying about the system.  It's
 * pkgbase if pkg is bootstrapped there, and /usr/bin/uname (which pkg
 * uses to find the ABI) belongs to a package.
 */
const PKGBASE_MSG: &str = "\
This system's base is managed by pkg(8) (\"packaged base\"), which is
incompatible with freebsd-update and freebsd-rustdate.  Use pkg to
update it; see https://wiki.freebsd.org/PkgBase for more information.";

pub(crate) fn pkgbase(conf: &Config) -> Result<(), String>
{
	match is_pkgbase(&pkg_target_args(conf)) {
		true  => Err(PKGBASE_MSG.to_string()),
		false => Ok(()),
	}
}

/// pkg(8) args to point it at the system we're working on.  For a jail
/// we use -j, so pkg reads the jail's package db from inside the jail
/// (as with freebsd-version, don't process jail-controlled files on the
/// host when we don't have to); for any other basedir, -r as f-u.sh.
fn pkg_target_args(conf: &Config) -> Vec<std::ffi::OsString>
{
	match &conf.jail {
		Some(j) => vec!["-j".into(), j.jid.to_string().into()],
		None => match conf.basedir() == std::path::Path::new("/") {
			true  => vec![],
			false => vec!["-r".into(), conf.basedir().into()],
		},
	}
}

fn is_pkgbase(target: &[std::ffi::OsString]) -> bool
{
	use std::process::{Command, Stdio};
	const PKG: &str = "/usr/sbin/pkg";

	let run = |args: &[&str]| -> bool {
		Command::new(PKG).args(target).args(args)
			.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
			.status()
			.map(|s| s.success())
			// No pkg at all (WITHOUT_PKGBOOTSTRAP)?  Then not pkgbase.
			.unwrap_or(false)
	};

	// Not bootstrapped -> can't be pkgbase.  Otherwise, it's pkgbase iff
	// uname comes from a package.
	run(&["-N"]) && run(&["which", "/usr/bin/uname"])
}



/*
 * There's a version check in freebsd-update.sh, that won't let you run
 * if it we're not a -RELEASE or near-RELEASE.  Things are a little hinky
 * since it's going based on the running kernel version from uname, and
 * boy is there a lot of uncertainty about details, but...  we'll do as
 * well as we can, by pretending from the kernel version we got from
 * freebsd-version.
 */
pub(crate) fn version(vers: &crate::info::Version) -> Result<(), String>
{
	let k = &vers.kernel;
	match k.reltype.as_ref() {
		// Common case
		"RELEASE" => Ok(()),
		s if s.starts_with("ALPHA") => Ok(()),
		s if s.starts_with("BETA")  => Ok(()),
		s if s.starts_with("RC")    => Ok(()),
		_ => Err(format!("Cannot upgrade from a version that is not a \
				release (including alpha, beta and release candidates).  \
				Currently running: {k}.  Upgrade by source, or to a \
				RELEASE/RELENG version, first; or give --as-version if \
				the version was misdetected.")),
	}
}



/// A jail runs on the host's kernel, so its userland can't be newer
/// than that kernel: syscalls and ABI it needs won't be there, and the
/// jail breaks.  Refuse an upgrade of a jail to a release (major.minor)
/// newer than the host kernel's.  Releases we can't parse as N.N aren't
/// refused; there's nothing sensible to compare.
pub(crate) fn jail_target(target: &crate::info::version::AVersion,
		host: &crate::info::version::AVersion) -> Result<(), String>
{
	let num = |r: &str| -> Option<(u32, u32)> {
		let (ma, mi) = r.split_once('.')?;
		Some((ma.parse().ok()?, mi.parse().ok()?))
	};
	match (num(&target.release), num(&host.release)) {
		(Some(t), Some(h)) if t > h => Err(format!("Refusing to upgrade a \
				jail to {target}: the host runs {host}, and a jail can't \
				run a userland newer than the host's kernel.  Upgrade the \
				host first, or give --allow-newer-than-host if this tree \
				won't run on this host.")),
		_ => Ok(()),
	}
}

#[cfg(test)]
mod tests
{
	use super::pkg_target_args;

	#[test]
	fn jail_target()
	{
		let v = |s: &str| s.parse::<crate::info::version::AVersion>().unwrap();
		let host = v("15.1-RELEASE-p8");

		// Same or older release: fine, whatever the patch levels
		assert!(super::jail_target(&v("15.1-RELEASE"), &host).is_ok());
		assert!(super::jail_target(&v("15.0-RELEASE"), &host).is_ok());
		assert!(super::jail_target(&v("14.3-RELEASE"), &host).is_ok());

		// Newer minor or major: refused, saying why
		let e = super::jail_target(&v("15.2-RELEASE"), &host).unwrap_err();
		assert!(e.contains("15.1-RELEASE-p8") && e.contains("--allow-newer-than-host"), "{e}");
		assert!(e.contains("upgrade a jail to 15.2-RELEASE") && !e.contains('\t'), "{e}");
		assert!(super::jail_target(&v("16.0-RELEASE"), &host).is_err());

		// Numeric, not string, comparison
		assert!(super::jail_target(&v("15.10-RELEASE"), &host).is_err());
		assert!(super::jail_target(&v("9.3-RELEASE"), &host).is_ok());

		// Unparseable: not refused
		assert!(super::jail_target(&v("x-RELEASE"), &host).is_ok());
	}
	use std::ffi::OsString;

	fn conf(extra: &[u8]) -> crate::config::Config
	{
		let args = crate::command::FrArgs::default();
		crate::config::load_config(extra, &args).unwrap()
	}

	#[test]
	fn release_types()
	{
		use super::version;
		let v = |s: &str| crate::info::version::fake(s).unwrap();
		for ok in ["15.1-RELEASE", "15.1-RELEASE-p8", "15.0-ALPHA2",
				"15.0-BETA3", "15.0-RC1-p1"]
		{ assert!(version(&v(ok)).is_ok(), "{ok}"); }
		for bad in ["15.1-STABLE", "16.0-CURRENT", "15.1-PRERELEASE"]
		{
			let e = version(&v(bad)).unwrap_err();
			assert!(e.contains(bad), "{e}");
		}
	}

	#[test]
	fn securelevels()
	{
		use super::securelevel_ok;
		assert!(securelevel_ok(-1).is_ok());
		assert!(securelevel_ok(0).is_ok());
		assert!(securelevel_ok(1).is_err());
		assert!(securelevel_ok(3).is_err());
	}

	#[test]
	fn pkg_args_root()
	{
		let c = conf(b"");
		assert!(pkg_target_args(&c).is_empty());
	}

	#[test]
	fn pkg_args_basedir()
	{
		let c = conf(b"BaseDir /some/where");
		let a = pkg_target_args(&c);
		assert_eq!(a, [OsString::from("-r"), OsString::from("/some/where")]);
	}

	#[test]
	fn pkg_args_jail()
	{
		// A jail uses -j <jid>, never -r on its path
		let mut c = conf(b"");
		c.jail = Some(crate::util::jail::JailInfo {
			name: "j".into(), jid: 4, path: "/jails/j".into() });
		let a = pkg_target_args(&c);
		assert_eq!(a, [OsString::from("-j"), OsString::from("4")]);
	}
}
