//! Info about running system version

#[derive(Debug)]
pub(crate) struct Version
{
	pub(crate) kernel: AVersion,
	pub(crate) user: AVersion,
}

#[derive(Debug, Clone, PartialOrd, Ord, PartialEq, Eq)]
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct AVersion
{
	/// The release: "12.3", "14.0", etc.
	pub(crate) release: String,
	/// The release type: "RELEASE", "STABLE", "RC1", etc.
	pub(crate) reltype: String,
	/// The patch level: "12.3-RELEASE-p2" -> Some(2)
	pub(crate) patch: Option<u32>,
}


use std::fmt;
impl fmt::Display for AVersion
{
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result
	{
		let vstr = mk_str(&self.release, &self.reltype, self.patch);
		write!(f, "{vstr}")
	}
}

impl fmt::Display for Version
{
	/// We presume whichever is 'higher' between kernel/user is our
	/// "current" version.
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result
	{
		let max = self.max();
		fmt::Display::fmt(max, f)
	}
}


impl Version
{
	pub(crate) fn max(&self) -> &AVersion
	{
		std::cmp::max(&self.kernel, &self.user)
	}
}


/// Gen a string of a particular set of version info.  This is useful
/// because we apparently takes bits of versions from different places
/// during this process sometimes...
pub(crate) fn mk_str(rel: &str, rtype: &str, patch: Option<u32>) -> String
{
	let pstr = mk_patch_str(patch);
	format!("{rel}-{rtype}{pstr}")
}


/// Gen a string describing a patchlevel
pub(crate) fn mk_patch_str(patch: Option<u32>) -> String
{
	match patch {
		Some(p) => format!("-p{p}"),
		None => "".to_string(),
	}
}


/// Get info about currently installed release stuff, from
/// freebsd-version.
use std::path::Path;
pub(crate) fn get(bdir: &Path) -> Result<Version, anyhow::Error>
{
	// For the system we're running on, its own freebsd-version is ours
	// to trust.  For any other tree, don't execute anything out of it:
	// whoever controls the tree would get to run code as us (usually
	// root).  Read the same info freebsd-version would instead.
	if bdir != Path::new("/")
	{
		return get_basedir(bdir);
	}

	let vout = run_freebsd_version(bdir)?;
	parse_freebsd_version(&vout)
}


/// Version info for a non-/ basedir, without executing anything in it.
///
/// - Userland: the USERLAND_VERSION baked into <bdir>/bin/freebsd-version
///   (it's a sh script; that's all `freebsd-version -u` prints).
/// - Kernel: what `freebsd-version -k` does; find the kernel via the
///   loader.conf's, and pull the version from its what(1) string.  If
///   there's no kernel (common in jails), use the userland version.
fn get_basedir(bdir: &Path) -> Result<Version, anyhow::Error>
{
	use crate::util::path_join;
	use anyhow::anyhow;

	let fvfile = path_join(bdir, "/bin/freebsd-version");
	let script = std::fs::read(&fvfile).map_err(|e| anyhow!(
			"Can't read {} to find the installed version ({e}); \
			use --as-version to give it", fvfile.display()))?;
	let user = parse_userland_script(&script)
			.map_err(|e| anyhow!("{}: {e}", fvfile.display()))?;

	let kernel = basedir_kernel_version(bdir).unwrap_or_else(|| user.clone());
	Ok(Version { kernel, user })
}


/// Pull USERLAND_VERSION="..." out of a freebsd-version script.
fn parse_userland_script(script: &[u8]) -> Result<AVersion, anyhow::Error>
{
	let s = String::from_utf8_lossy(script);
	for line in s.lines()
	{
		if let Some(v) = line.trim().strip_prefix("USERLAND_VERSION=")
		{
			let v = v.trim().trim_matches('"');
			return parse_version_row(v, "userland");
		}
	}
	anyhow::bail!("no USERLAND_VERSION found")
}


/// Installed kernel version under a basedir, as `freebsd-version -k`
/// would find it.  None if we can't find/read/parse one.
fn basedir_kernel_version(bdir: &Path) -> Option<AVersion>
{
	use crate::util::path_join;

	// freebsd-version: $LOADER_DIR/${kernel:-kernel}/${bootfile:-kernel}
	let mut kernel  = "kernel".to_string();
	let mut bootfile = "kernel".to_string();
	for lc in ["/boot/defaults/loader.conf", "/boot/loader.conf",
			"/boot/loader.conf.local"]
	{
		let data = match std::fs::read(path_join(bdir, lc)) {
			Ok(d) => d,
			Err(_) => continue,
		};
		for line in String::from_utf8_lossy(&data).lines()
		{
			match parse_loader_line(line) {
				Some(("kernel", v))   => kernel = v.to_string(),
				Some(("bootfile", v)) => bootfile = v.to_string(),
				_ => (),
			}
		}
	}

	// Stay inside the tree.
	if kernel.split('/').chain(bootfile.split('/')).any(|c| c == "..")
	{ return None; }

	let kfile = path_join(bdir, format!("/boot/{kernel}/{bootfile}"));
	let data = std::fs::read(kfile).ok()?;
	parse_kernel_whatstr(&data)
}


/// freebsd-version's loader.conf matching: a line that starts with
/// `name=value` or `name="value"`, value from [-./0-9A-Z_a-z].
fn parse_loader_line(line: &str) -> Option<(&str, &str)>
{
	let (name, rest) = line.split_once('=')?;
	let mut nc = name.chars();
	let first = nc.next()?;
	if !(first.is_ascii_alphabetic() || first == '_') { return None; }
	if !nc.all(|c| c.is_ascii_alphanumeric() || c == '_') { return None; }

	let ok = |c: char| c.is_ascii_alphanumeric() || "-./_".contains(c);
	let val = match rest.strip_prefix('"') {
		Some(q) => {
			let end = q.find('"')?;
			let v = &q[..end];
			if v.is_empty() || !v.chars().all(ok) { return None; }
			v
		},
		None => {
			// LOADER_RE1: the longest valid prefix, then anything
			let end = rest.find(|c: char| !ok(c)).unwrap_or(rest.len());
			if end == 0 { return None; }
			&rest[..end]
		},
	};
	Some((name, val))
}


/// `what -qs <kernel> | sed -n 's/^FreeBSD \([-.0-9A-Za-z]*\) .*$/\1/p'`
///
/// what(1): the text after the first "@(#)", up to a `"`, `>`, `\`,
/// newline, or NUL.
fn parse_kernel_whatstr(data: &[u8]) -> Option<AVersion>
{
	let pat = b"@(#)";
	let start = data.windows(pat.len()).position(|w| w == pat)? + pat.len();
	let rest = &data[start..];
	let end = rest.iter().position(|c| b"\">\\\n\0".contains(c))
			.unwrap_or(rest.len());
	let ws = std::str::from_utf8(&rest[..end]).ok()?;

	let vers = ws.strip_prefix("FreeBSD ")?;
	let (vers, _) = vers.split_once(' ')?;
	if vers.is_empty()
		|| !vers.chars().all(|c| c.is_ascii_alphanumeric() || "-.".contains(c))
	{ return None; }
	vers.parse().ok()
}


/// Get the installed version of a jail.
///
/// A jail runs on the host's kernel and has no kernel of its own, so as
/// with `freebsd-update -j`, the jail's userland version is all there is;
/// we use it for both kernel and user.
pub(crate) fn get_jail(jid: i64) -> Result<Version, anyhow::Error>
{
	let vout = crate::util::jail::userland_version(jid)?;
	parse_userland_only(&vout)
}

fn parse_userland_only(vout: &[u8]) -> Result<Version, anyhow::Error>
{
	let vstr = std::str::from_utf8(vout)
		.map_err(|e| anyhow::anyhow!("Error parsing jail version: {e}"))?;
	let lines: Vec<&str> = vstr.lines().filter(|l| !l.is_empty()).collect();
	if lines.len() != 1
	{
		anyhow::bail!("Expected 1 line of jail version, not {}", lines.len());
	}
	let user = parse_version_row(lines[0], "user")?;
	let kernel = user.clone();
	Ok(Version { kernel, user })
}


/// Generate a fake version from a given string
pub(crate) fn fake(vstr: &str) -> Result<Version, anyhow::Error>
{
	let kernel = parse_version_row(vstr, "kernel")?;
	let user   = parse_version_row(vstr, "user")?;
	Ok(Version { kernel, user })
}


/// Get info about currently installed release stuff, from
/// freebsd-version.
/// Run freebsd-version to get kernel/user version info
fn run_freebsd_version(bdir: &Path) -> Result<Vec<u8>, anyhow::Error>
{
	use crate::util::path_join;
	let vcmd = path_join(bdir, "/bin/freebsd-version");
	let vout = std::process::Command::new(&vcmd)
			.env("ROOT", bdir)
			.arg("-ku").output();

	match vout {
		Ok(o) if o.status.success() => Ok(o.stdout),
		_ => {
			// Try separately.  This is common in jails where -k will fail.
			let vout_u = std::process::Command::new(&vcmd)
					.env("ROOT", bdir)
					.arg("-u").output().map_err(|e| {
						anyhow::anyhow!("Running freebsd-version -u: {e}")
					})?;
			if !vout_u.status.success() {
				anyhow::bail!("freebsd-version -u failed: {}",
						String::from_utf8_lossy(&vout_u.stderr));
			}

			let vout_k = std::process::Command::new(&vcmd)
					.env("ROOT", bdir)
					.arg("-k").output();

			let mut ret = Vec::new();
			match vout_k {
				Ok(o) if o.status.success() => ret.extend_from_slice(&o.stdout),
				_ => ret.extend_from_slice(&vout_u.stdout),
			}
			ret.push(b'\n');
			ret.extend_from_slice(&vout_u.stdout);
			Ok(ret)
		}
	}
}

fn parse_freebsd_version(vout: &[u8]) -> Result<Version, anyhow::Error>
{
	use anyhow::bail;

	// Let's just assume it gave us 7-bit ASCII and we'll work on String's.
	let outlbufs = vout.split(|b| *b == b'\n');
	let outlstr: Result<Vec<&str>, _> = outlbufs
		.map(|l| std::str::from_utf8(l))
		.collect();
	let mut outlstr = match outlstr {
		Ok(v) => v,
		Err(e) => bail!("Error parsing version: {}", e),
	};
	// And skip the trailing blank
	outlstr.retain(|l| l.len() > 0);

	if outlstr.len() != 2
	{
		bail!("Expected 2 lines, not {}", outlstr.len());
	}

	// OK, first line is kernel, second is userland
	let kernel = parse_version_row(outlstr[0], "kernel")?;
	let user =   parse_version_row(outlstr[1], "user")?;

	Ok(Version { kernel, user })
}

fn parse_version_row(row: &str, rdesc: &str) -> Result<AVersion, anyhow::Error>
{
	row.parse().map_err(|e| anyhow::anyhow!("Error in {rdesc}: {e}"))
}

impl std::str::FromStr for AVersion
{
	type Err = String;

	fn from_str(s: &str) -> Result<Self, Self::Err>
	{
		// <version>-p<patch>
		let mut riter = s.split("-p");
		let relbit = riter.next().ok_or("No release")?;
		let pat = riter.next();

		// <version> = 1.2-STABLE, etc
		let mut rsp = relbit.split("-");
		let release = rsp.next()
			.map(|s| s.to_string())
			.ok_or_else(|| format!("No version"))?;
		let reltype = rsp.next()
			.map(|s| s.to_string())
			.ok_or_else(|| format!("No version type"))?;

		let patch = match pat {
			None => None,
			Some(s) => {
				let pnum = s.parse::<u32>()
					.map_err(|e| format!("Bad patch version: {}", e))?;
				Some(pnum)
			},
		};
		Ok(AVersion { release, reltype, patch })
	}
}


#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	fn version()
	{
		// Basic test
		let vout = br##"
12.3-STABLE
12.3-RELEASE-p2
"##;
		let vers = parse_freebsd_version(vout).unwrap();
		assert_eq!(vers.kernel.release, "12.3");
		assert_eq!(vers.kernel.reltype, "STABLE");
		assert_eq!(vers.kernel.patch, None);
		assert_eq!(vers.user.release, "12.3");
		assert_eq!(vers.user.reltype, "RELEASE");
		assert_eq!(vers.user.patch, Some(2));
	}

	#[test]
	fn userland_script()
	{
		let s = b"#!/bin/sh\nset -e\nUSERLAND_VERSION=\"15.1-RELEASE-p8\"\n: ${ROOT:=}\n";
		let v = parse_userland_script(s).unwrap();
		assert_eq!(v.to_string(), "15.1-RELEASE-p8");
		assert!(parse_userland_script(b"#!/bin/sh\necho hi\n").is_err());
	}

	#[test]
	fn loader_lines()
	{
		assert_eq!(parse_loader_line("kernel=\"kernel.old\""),
				Some(("kernel", "kernel.old")));
		assert_eq!(parse_loader_line("kernel=GENERIC # comment"),
				Some(("kernel", "GENERIC")));
		assert_eq!(parse_loader_line("bootfile=\"kernel\"  "),
				Some(("bootfile", "kernel")));
		assert_eq!(parse_loader_line("# kernel=foo"), None);
		assert_eq!(parse_loader_line(" kernel=foo"), None);
		assert_eq!(parse_loader_line("kernel=$(evil)"), None);
		assert_eq!(parse_loader_line("kernel=\"\""), None);
	}

	#[test]
	fn kernel_whatstr()
	{
		let mut k = b"\x7fELF junk\0more@(#)FreeBSD 15.1-RELEASE-p8 releng/15.1-n283714-3eb35a58c777 GENERIC amd64\n\0@(#)other".to_vec();
		let v = parse_kernel_whatstr(&k).unwrap();
		assert_eq!(v.to_string(), "15.1-RELEASE-p8");

		// First what-string isn't the FreeBSD one -> nothing, like the sed
		k.splice(0..0, b"@(#)something else\0".iter().copied());
		assert!(parse_kernel_whatstr(&k).is_none());
		assert!(parse_kernel_whatstr(b"no marker here").is_none());
	}

	/// Our native reading must agree with the real freebsd-version on
	/// the system the tests run on (FreeBSD only, like the sysctl tests).
	#[test]
	fn basedir_matches_freebsd_version()
	{
		let real = parse_freebsd_version(&run_freebsd_version(
				Path::new("/")).unwrap()).unwrap();
		let native = get_basedir(Path::new("/")).unwrap();
		assert_eq!(native.user, real.user);
		assert_eq!(native.kernel, real.kernel);
	}

	#[test]
	fn jail_version()
	{
		let vers = parse_userland_only(b"15.1-RELEASE-p8\n").unwrap();
		assert_eq!(vers.user.release, "15.1");
		assert_eq!(vers.user.patch, Some(8));
		assert_eq!(vers.kernel, vers.user);

		// Garbage / multi-line output is rejected
		assert!(parse_userland_only(b"").is_err());
		assert!(parse_userland_only(b"15.1-RELEASE\n15.0-RELEASE\n").is_err());
	}

	#[test]
	fn fake_version()
	{
		// Test a fake one
		let fver = "1.2.3-RC1-p1";
		let vers = super::fake(fver).unwrap();
		assert_eq!(vers.kernel.release, "1.2.3");
		assert_eq!(vers.user.release,   "1.2.3");

		assert_eq!(vers.kernel.reltype, "RC1");
		assert_eq!(vers.user.reltype,   "RC1");

		assert_eq!(vers.kernel.patch, Some(1));
		assert_eq!(vers.user.patch,   Some(1));
	}

	#[test]
	fn display_version()
	{
		let vout = br##"
12.3-RELEASE
12.3-RELEASE-p2
"##;
		let mut vers = parse_freebsd_version(vout).unwrap();
		assert_eq!(vers.to_string(), "12.3-RELEASE-p2");
		vers.kernel.patch = Some(3);
		assert_eq!(vers.to_string(), "12.3-RELEASE-p3");
	}
}
