//! Kernel backup handling
use std::path::{Path, PathBuf};

use crate::config::Config;


/// Top-level: do a backup
///
/// This is the "outside" bit of f-u.sh's backup_kernel(), honoring its
/// BackupKernel, BackupKernelDir, and BackupKernelSymbolFiles settings.
pub(crate) fn backup_kernel(config: &Config) -> Result<(), anyhow::Error>
{
	// Only if so configured
	if !config.backup_kernel { return Ok(()); }

	let basedir = config.basedir();

	// XXX f-u.sh seems a little broken WRT ${BASEDIR} here; it always
	// uses the `kern.bootfile` result for the 'running kernel'.  But
	// that doesn't make a ton of sense when we're not installing in /.
	// So I'm gonna choose to break stride with it; if we're in /, we use
	// kernel::dir(), but otherwise I just hardcode /boot/kernel.  Maybe
	// we'd need to add config for this if it starts to matter...
	use std::ffi::OsStr;
	let slash: &OsStr = "/".as_ref();
	let srcdir: PathBuf = match basedir.as_os_str() == slash {
		true => crate::info::kernel::dir()?,
		false => "/boot/kernel".to_string(),
	}.into();

	// If there's no kernel in that place, there's nothing to backup.
	let skern = crate::util::path_join(basedir, &srcdir).join("kernel");
	if !skern.exists() { return Ok(()); }

	let bakdir = match backup_dir(basedir, &config.backup_kernel_dir) {
		Some(p) => p,
		None => anyhow::bail!("Could not find valid backup dir ({})",
				crate::util::path_join(basedir, &config.backup_kernel_dir)
					.display()),
	};

	// JFDI
	do_backup(basedir, &srcdir, &bakdir, config.backup_kernel_symbol_files)?;
	Ok(())
}



/// Is this a debug symbol file, which f-u.sh leaves out of the backup
/// unless BackupKernelSymbolFiles is set?  (`! -name *.debug -a ! -name
/// *.symbols`)
fn is_symbol_file(name: &std::ffi::OsStr) -> bool
{
	let n = name.as_encoded_bytes();
	n.ends_with(b".debug") || n.ends_with(b".symbols")
}


/// Backup one kernel dir to another.
///
/// Generally, this is in the form "backup running kernel to <bakdir>.
/// f-u.sh does this by doing some mtree dances, excluding certain files,
/// then doing some hardlink magic.  We just assume it's a flat tree, as
/// seems to be the common case, so we don't need mtree shenanigans.
/// Just cross-link the files.
///
/// Roughly the active part of f-u.sh's backup_kernel().
fn do_backup(basedir: &Path, spath: &Path, dpath: &Path, symbols: bool)
		-> std::io::Result<()>
{
	use crate::util::path_join;
	use std::fs;

	let src = path_join(basedir, spath);
	let dst = path_join(basedir, dpath);

	// Remove the destination path if it exists
	if dst.exists()
	{
		// JIC
		if !dst.is_dir()
		{
			// Fudge up an IO error.
			use std::io::{Error, ErrorKind};
			// EK::NotADirectory is probably a good choice, but so far
			// not stabilized.
			let ek = ErrorKind::AlreadyExists;
			let dp = dpath.display();
			let err = Error::new(ek, format!("{dp} is not a directory"));
			return Err(err);
		}

		// Whack it
		fs::remove_dir_all(&dst)?;
	}


	// Make the dest, with our little flag file.
	fs::create_dir_all(&dst)?;
	fs::File::create(dst.join(".freebsd-update"))?;


	// And hardlink over all the file/symlinks.  We currently silently
	// skip dirs, since they shouldn't be there, but if they are, we
	// choose not to blow up for now...
	//
	// Not attempting to handle <src> and <dst> dirs being on separate
	// filesystems until I have a reason to bother.
	for f in fs::read_dir(&src)?
	{
		// Dunno what sorta Error we'd get here, but it's probably pretty
		// fatal.
		let f = f?;

		// Dir?  Wacky....
		if f.file_type()?.is_dir() { continue };

		// Otherwise link it over
		let fsrc = f.path();
		let fname = match fsrc.file_name() {
			Some(n) => n,
			None    => continue,  // ???
		};
		if !symbols && is_symbol_file(fname) { continue; }
		let fdst = dst.join(fname);

		fs::hard_link(&fsrc, &fdst)?;
	}


	// Well that's it then.
	Ok(())
}



/// Find candidate backup kernel directory.
///
/// f-u.sh backup_kernel_finddir(): use the configured dir if it doesn't
/// exist or is flagged as "ours" by the file we touch in it; else try
/// again with a counter (1-9) replacing any trailing digit.
fn backup_dir(basedir: &Path, kd: &Path) -> Option<PathBuf>
{
	use crate::util::path_join as pj;

	let fufile = ".freebsd-update";
	let usable = |d: &Path| -> bool {
		let ddir = pj(basedir, d);
		!ddir.exists() || (ddir.is_dir() && ddir.join(fufile).is_file())
	};

	// Common case
	if usable(kd) { return Some(kd.to_path_buf()); }

	// Try bumping 'em.  f-u.sh strips one trailing digit each time, then
	// appends the count.
	let mut name = kd.as_os_str().to_string_lossy().into_owned();
	for i in 1..=9
	{
		if name.ends_with(|c: char| c.is_ascii_digit()) { name.pop(); }
		name.push_str(&i.to_string());
		let cand = PathBuf::from(&name);
		if usable(&cand) { return Some(cand); }
	}

	// I give up...
	None
}


#[cfg(test)]
mod tests
{
	use super::*;
	use std::fs;

	#[test]
	fn symbol_files()
	{
		assert!(is_symbol_file("kernel.debug".as_ref()));
		assert!(is_symbol_file("if_em.ko.symbols".as_ref()));
		assert!(!is_symbol_file("kernel".as_ref()));
		assert!(!is_symbol_file("linker.hints".as_ref()));
	}

	#[test]
	fn finddir()
	{
		let td = tempfile::tempdir().unwrap();
		let bd = td.path();
		fs::create_dir_all(bd.join("boot")).unwrap();
		let kd = Path::new("/boot/kernel.old");

		// Doesn't exist: use it
		assert_eq!(backup_dir(bd, kd).unwrap(), kd);

		// Exists and isn't ours: kernel.old1
		fs::create_dir(bd.join("boot/kernel.old")).unwrap();
		assert_eq!(backup_dir(bd, kd).unwrap(), Path::new("/boot/kernel.old1"));

		// kernel.old1 isn't ours either: kernel.old2 (not kernel.old12)
		fs::create_dir(bd.join("boot/kernel.old1")).unwrap();
		assert_eq!(backup_dir(bd, kd).unwrap(), Path::new("/boot/kernel.old2"));

		// Ours (flag file): reused
		fs::File::create(bd.join("boot/kernel.old/.freebsd-update")).unwrap();
		assert_eq!(backup_dir(bd, kd).unwrap(), kd);
	}

	#[test]
	fn backup_skips_symbols_unless_asked()
	{
		let td = tempfile::tempdir().unwrap();
		let bd = td.path();
		let kdir = bd.join("boot/kernel");
		fs::create_dir_all(&kdir).unwrap();
		for f in ["kernel", "if_em.ko", "kernel.debug", "if_em.ko.symbols"]
		{ fs::write(kdir.join(f), f).unwrap(); }

		let names = |d: &Path| -> Vec<String> {
			let mut v: Vec<_> = fs::read_dir(d).unwrap()
				.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
			v.sort();
			v
		};

		let (s, d) = (Path::new("/boot/kernel"), Path::new("/boot/kbak"));
		do_backup(bd, s, d, false).unwrap();
		assert_eq!(names(&bd.join("boot/kbak")),
				[".freebsd-update", "if_em.ko", "kernel"]);

		do_backup(bd, s, d, true).unwrap();
		assert_eq!(names(&bd.join("boot/kbak")),
				[".freebsd-update", "if_em.ko", "if_em.ko.symbols", "kernel",
				"kernel.debug"]);
	}
}
