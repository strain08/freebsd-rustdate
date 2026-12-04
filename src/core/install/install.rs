//! Higher-level rolled up install routines.
//!
//! These were originally just internals of src/install.rs, but are big
//! enough and otherwise useful enough to share.
use crate::core::RtDirs;
use crate::metadata::MetadataLine;
use crate::metadata::SplitTypes;
use crate::util::{plural, path_join};
use crate::core::install as install;

use std::io::{stdout, Write as _};
use std::collections::HashMap;
use std::path::{Path, PathBuf};



// Predef some RE's for reuse.  Too bad this isn't const...  I guess I
// could do some Once tricks.
use regex_lite::Regex;
pub(crate) fn re_linker_file() -> Regex
{
	Regex::new(r"^/libexec/ld-elf.*\.so\.[0-9]+$")
		.expect("I can rite regex")
}
pub(crate) fn re_so_file() -> Regex
{
	Regex::new(r".*/lib/.*\.so\.[0-9]+$")
		.expect("I can rite regex")
}



/// Install priority of a shared lib: libsys, libc, libthr first (in that
/// order), then everything else.  Same patterns as f-u.sh's
/// install_files(): `[^|]*/lib/libX\.so\.[0-9]+`.
fn shlib_rank(p: &str) -> u8
{
	let base = match p.rsplit_once("/lib/") {
		Some((_, b)) => b,
		None => return 3,
	};
	let is = |name: &str| -> bool {
		match base.strip_prefix(name).and_then(|r| r.strip_prefix(".so.")) {
			Some(n) => !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()),
			None => false,
		}
	};
	if is("libsys") { 0 }
	else if is("libc") { 1 }
	else if is("libthr") { 2 }
	else { 3 }
}


/// Once we have a SplitTypes, install it all.
pub(crate) fn split(smd: SplitTypes, rtdirs: &RtDirs, basedir: &Path,
		dry: bool)
		-> Result<(), anyhow::Error>
{
	// Now start installing the bits.  f-u.sh just goes through the
	// manifest lexically and splats things in place.  I'm going to do it
	// by type instead; handle all the dirs, then the files, then the
	// links.
	//
	// Maybe should look at setting up threadpools for this, but it's not
	// quite trivial; we have to worry about ordering issues.  At least
	// for dirs...   hm.  Revisit this.
	let dry_do_one = |hm: &HashMap<_, _>|
			-> Result<(), anyhow::Error> {
		match dry {
			true => {
				println!("  (dry run, not installing)");
				Ok(())
			},
			false => do_mdl_installs(hm, rtdirs, basedir)
		}
	};

	let dlen = smd.dirs.len();
	let flen = smd.files.len();
	let slen = smd.syms.len();
	let hlen = smd.hards.len();

	if dlen > 0
	{
		println!("{} director{}", dlen,
			if dlen > 1 { "ies" } else { "y" });
		dry_do_one(&smd.dirs)?;
	}

	if flen > 0
	{
		println!("{} file{}", flen, plural(flen));
		dry_do_one(&smd.files)?;
	}

	if slen > 0
	{
		println!("{} symlink{}", slen, plural(slen));
		dry_do_one(&smd.syms)?;
	}

	if hlen > 0
	{
		println!("{} hardlink{}", hlen, plural(hlen));
		dry_do_one(&smd.hards)?;
	}



	// Second pass: set schg flags.
	let flen = smd.flags.len();
	if flen > 0 && dry
	{
		println!("{flen} flag{}  (dry run)", plural(flen));
	}
	else if flen > 0 && crate::util::euid() != 0
	{
		println!("Not setting {flen} flag{} because you're not root.",
				plural(flen));
	}
	else if flen > 0
	{
		// Not bothering to progress this, there's rarely
		// non-single-digit.
		print!("Setting {flen} flag{}...  ", plural(flen));
		stdout().flush()?;
		set_flags(&smd.flags, basedir)?;
		println!("Done.");
	}

	Ok(())
}


/// Set the flags from each line on its path under basedir.
fn set_flags(flags: &HashMap<PathBuf, MetadataLine>, basedir: &Path)
		-> Result<(), anyhow::Error>
{
	for (p, mdl) in flags
	{
		let flags = mdl.flags().expect("Must exist if we get here");
		install::flags(&path_join(basedir, p), flags)?;
	}
	Ok(())
}



use indicatif::ProgressBar;

/// Iterate over a set of MetadataLine's, doing the installs.
///
/// In practice, when we call this, all the MetadataLine's are of a
/// single type, since we do one type at a time.  The generic
/// MetadataLine layer is really just to let us wrap up all the stuff
/// that happens _around_ installing the lines.
///
/// This is slightly complicated by the desire to do things in a
/// particular order.  Since we get run here via install_split(), it
/// already handles the "do dirs first" etc bits of the ordering.  So
/// we'll impl f-u.sh's ordering that mostly applies to files.
///
/// Strictly, this gives us a different answer, because we're not
/// intermingling files, symlinks, and hardlinks like f-u.sh is.  It
/// feels like there are drawbacks both ways though, so I'm going to
/// forge ahead.
fn do_mdl_installs(hm: &HashMap<PathBuf, MetadataLine>, rtdirs: &RtDirs,
		basedir: &Path) -> Result<(), anyhow::Error>
{
	use crate::metadata::MetadataLine as ML;

	let pb = crate::util::progress_bar(hm.len().try_into().unwrap());


	// If one entry is a dir, they're all dirs, so just shortcut and make
	// them all.
	if let Some(m) = hm.values().next()
	{
		match m
		{
			ML::Dir(_) => {
				let paths: Vec<_> = hm.keys().sorted().collect();
				let ret = do_mdl_installs_inner(&paths, &pb, hm,
						rtdirs, basedir);
				pb.finish();
				return ret;
			},
			_ => (),
		}
	}


	// As f-u.sh does, split into 3 batches: runtime linker, shared libs,
	// other stuff.  Very few linkers, up to a couple hundred libs, and
	// however much there is everything else, as our size guesses.
	let mut lds    = Vec::with_capacity(2);
	let mut shlibs = Vec::with_capacity(128);
	let mut rest   = Vec::with_capacity(hm.len());

	// What're the rules...
	let linker = re_linker_file();
	let shlib = re_so_file();

	use itertools::Itertools as _;
	for p in hm.keys().sorted()
	{
		// regex_lite really wants a &str for matching, so str-ify our
		// path I guess...
		let pstr = String::from_utf8_lossy(p.as_os_str().as_encoded_bytes());

		if linker.is_match(&pstr)
		{ lds.push(p); }
		else if shlib.is_match(&pstr)
		{ shlibs.push(p); }
		else
		{ rest.push(p); }
	}

	// Within the shared libs, f-u.sh puts libsys, libc, and libthr (in
	// that order) ahead of everything else: libc depends on libsys
	// (14 -> 15 upgrades introduce libsys), and everything depends on
	// libc.  Stable sort, so the rest stays in path order.
	shlibs.sort_by_key(|p| shlib_rank(
			&String::from_utf8_lossy(p.as_os_str().as_encoded_bytes())));


	// OK, now go through 'em in order
	let doit = |v| {
		do_mdl_installs_inner(v, &pb, hm, rtdirs, basedir)
	};
	doit(&lds)?;
	doit(&shlibs)?;
	doit(&rest)?;


	// And that's it
	pb.finish();
	Ok(())
}

fn do_mdl_installs_inner(paths: &[impl AsRef<Path>], pb: &ProgressBar,
		hm: &HashMap<PathBuf, MetadataLine>, rtdirs: &RtDirs,
		basedir: &Path) -> Result<(), anyhow::Error>
{
	use crate::metadata::MetadataLine as ML;

	for p in paths
	{
		let mdl = hm.get(p.as_ref()).unwrap();
		let dst = path_join(basedir, p);
		match mdl
		{
			ML::Dir(m)      => install::dir(&dst, m)?,
			ML::File(m)     => install::file(&dst, m, &rtdirs)?,
			ML::SymLink(m)  => install::symlink(&dst, m)?,
			ML::HardLink(m) => install::link(&dst, m, basedir)?,
			_ => unreachable!("Impossible!"),
		}
		pb.inc(1);
	}

	Ok(())
}


#[cfg(test)]
mod tests
{
	use super::shlib_rank;

	#[test]
	fn flags_go_under_basedir()
	{
		// The flags must land on the file in the tree we're installing
		// to, not on the same-named path of the running system.  Use a
		// user flag (nodump), which any owner can set and clear.
		use crate::metadata::{MetaFile, MetadataLine};
		use std::collections::HashMap;
		use std::path::PathBuf;

		let td = tempfile::tempdir().unwrap();
		let name = "rustdate-flagtest-file";
		let tf = td.path().join(name);
		std::fs::write(&tf, b"x").unwrap();

		let mut mf = MetaFile::default();
		mf.path = PathBuf::from(format!("/{name}"));
		mf.flags = libc::UF_NODUMP as _;
		let mut flags: HashMap<PathBuf, MetadataLine> = HashMap::new();
		flags.insert(mf.path.clone(), mf.into());

		let r = super::set_flags(&flags, td.path());

		// Nothing appeared at the host-side path
		assert!(!PathBuf::from(format!("/{name}")).exists());
		r.unwrap();
		let (st, _) = crate::util::lstat(&tf).unwrap();
		assert_eq!(st.flags as u64 & libc::UF_NODUMP as u64,
				libc::UF_NODUMP as u64, "nodump set on {}", tf.display());
	}

	#[test]
	fn shlib_ranks()
	{
		assert_eq!(shlib_rank("/lib/libsys.so.7"), 0);
		assert_eq!(shlib_rank("/lib/libc.so.7"), 1);
		assert_eq!(shlib_rank("/lib/libthr.so.3"), 2);
		assert_eq!(shlib_rank("/usr/lib/libc.so.7"), 1);

		// Not the core libs
		assert_eq!(shlib_rank("/lib/libcrypt.so.5"), 3);
		assert_eq!(shlib_rank("/usr/lib/libc++.so.1"), 3);
		assert_eq!(shlib_rank("/lib/libc.so"), 3);
		assert_eq!(shlib_rank("/lib/libc.so.7.debug"), 3);
		assert_eq!(shlib_rank("/usr/lib32/libc.so.7"), 3);
	}

	#[test]
	fn shlib_order()
	{
		// Alphabetical (as we get them) puts libc before libsys; ranking
		// must fix that while leaving the rest in path order.
		let mut v = vec!["/lib/libalias.so.7", "/lib/libc.so.7",
				"/lib/libcrypt.so.5", "/lib/libsys.so.7", "/lib/libthr.so.3",
				"/lib/libz.so.6"];
		v.sort_by_key(|p| shlib_rank(p));
		assert_eq!(v, ["/lib/libsys.so.7", "/lib/libc.so.7",
				"/lib/libthr.so.3", "/lib/libalias.so.7",
				"/lib/libcrypt.so.5", "/lib/libz.so.6"]);
	}
}
