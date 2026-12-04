//! Put the git commit into the version string that `-V` shows, e.g.
//! "0.6.1 (d973181 2026-12-04)", or "0.6.1 (d973181-dirty 2026-12-04)"
//! when built with uncommitted changes.  Outside a git checkout of this
//! crate (a release tarball, a ports build) it's just the Cargo version.

use std::path::Path;
use std::process::Command;


/// Run git in the crate dir; its trimmed output if it worked.
fn git(args: &[&str]) -> Option<String>
{
	let out = Command::new("git").args(args).output().ok()?;
	if !out.status.success() { return None; }
	let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
	match s.is_empty() {
		true  => None,
		false => Some(s),
	}
}


fn main()
{
	let pkgver = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
	let mdir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();

	// Only describe our own checkout: built inside some other repo (a
	// ports tree, say), git would answer for that repo instead.
	let ours = match git(&["rev-parse", "--show-toplevel"]) {
		Some(top) => {
			let canon = |p: &str| std::fs::canonicalize(p).ok();
			canon(&top).is_some() && canon(&top) == canon(&mdir)
		},
		None => false,
	};

	let version = match ours {
		false => pkgver,
		true  => {
			let desc = git(&["describe", "--always", "--dirty", "--abbrev=7"]);
			let date = git(&["log", "-1", "--format=%cs"]);
			match (desc, date) {
				(Some(d), Some(t)) => format!("{pkgver} ({d} {t})"),
				(Some(d), None)    => format!("{pkgver} ({d})"),
				_                  => pkgver,
			}
		},
	};
	println!("cargo:rustc-env=FRD_VERSION={version}");

	// Rerun when the commit or the tree changes, so the hash and -dirty
	// stay current.
	for p in ["build.rs", "Cargo.toml", "Cargo.lock", "src"]
	{
		println!("cargo:rerun-if-changed={p}");
	}
	if ours
	{
		if let Some(gd) = git(&["rev-parse", "--git-dir"])
		{
			let gd = Path::new(&gd);
			for f in ["HEAD", "index", "packed-refs"]
			{
				println!("cargo:rerun-if-changed={}", gd.join(f).display());
			}
			if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"])
			{
				println!("cargo:rerun-if-changed={}", gd.join(r).display());
			}
		}
	}
}
