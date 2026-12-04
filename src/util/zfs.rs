//! ZFS snapshots of a target tree (a jail or `--basedir`).
//!
//! On the host, `install` makes a boot environment to come back to.  A
//! jail or other tree gets none of that, so when it's the root of its
//! own ZFS dataset we snapshot it instead; `zfs rollback` is then the
//! way back.

use std::path::{Path, PathBuf};
use std::process::Command;

// Always the host's own zfs, by absolute path; never anything via $PATH
// or under the tree we're updating.
const ZFS: &str = "/sbin/zfs";


/// What statfs(2) says about the filesystem a path is on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MountInfo
{
	/// Filesystem type ("zfs", "ufs", ...)
	fstype: String,
	/// Where it's mounted
	on: PathBuf,
	/// What's mounted there; for ZFS, the dataset name
	from: String,
}


/// The ZFS dataset whose root is exactly `dir`, if there is one.
///
/// `None` if `dir` isn't on ZFS, or is only a subdirectory of some
/// dataset (snapshotting that would catch, and a rollback would undo,
/// much more than the tree).  Nothing from the tree is run: this is just
/// statfs(2).
pub(crate) fn dataset_at(dir: &Path) -> Result<Option<String>, anyhow::Error>
{
	// The mount table has real paths; compare against one.
	let dir = std::fs::canonicalize(dir)
			.map_err(|e| anyhow::anyhow!("{}: {e}", dir.display()))?;
	let mi = statfs(&dir)?;
	Ok(dataset_from(&mi, &dir))
}


fn dataset_from(mi: &MountInfo, dir: &Path) -> Option<String>
{
	match mi.fstype == "zfs" && mi.on == dir {
		true  => Some(mi.from.clone()),
		false => None,
	}
}


fn statfs(dir: &Path) -> Result<MountInfo, anyhow::Error>
{
	use std::ffi::{CStr, CString};
	use std::os::unix::ffi::OsStrExt as _;

	let cdir = CString::new(dir.as_os_str().as_bytes())?;
	// SAFETY: statfs is plain old data; all-zeroes is a valid value, and
	// statfs(2) fills it in.
	let mut sfs: libc::statfs = unsafe { std::mem::zeroed() };
	let ret = unsafe { libc::statfs(cdir.as_ptr(), &mut sfs) };
	if ret != 0
	{
		let e = std::io::Error::last_os_error();
		anyhow::bail!("statfs {}: {e}", dir.display());
	}

	// The kernel NUL-terminates these fixed-size arrays.
	let cs = |a: &[libc::c_char]| -> String {
		unsafe { CStr::from_ptr(a.as_ptr()) }.to_string_lossy().into_owned()
	};
	Ok(MountInfo {
		fstype: cs(&sfs.f_fstypename),
		on:     cs(&sfs.f_mntonname).into(),
		from:   cs(&sfs.f_mntfromname),
	})
}


/// The snapshot name for an install of `version` at `ts`.
///
/// ZFS allows letters, digits, and `_-.:` in a snapshot name; anything
/// else (there shouldn't be any) becomes `_`.
pub(crate) fn snap_name(version: &str, ts: &str) -> String
{
	format!("rustdate_{version}_{ts}").chars()
		.map(|c| match c.is_ascii_alphanumeric() || "_-.:".contains(c) {
			true  => c,
			false => '_',
		})
		.collect()
}


/// The datasets under `ds` (not including it), if any.
pub(crate) fn children(ds: &str) -> Result<Vec<String>, anyhow::Error>
{
	let out = Command::new(ZFS)
			.args(["list", "-H", "-o", "name", "-r", "-t", "filesystem,volume", ds])
			.output()?;
	if !out.status.success()
	{
		anyhow::bail!("zfs list {ds} failed: {}",
				String::from_utf8_lossy(&out.stderr).trim());
	}
	Ok(String::from_utf8_lossy(&out.stdout).lines()
			.filter(|l| !l.is_empty() && *l != ds)
			.map(String::from).collect())
}


/// Snapshot `ds` and everything under it as `ds@snap`.
///
/// Recursive, so a tree split over several datasets (e.g. a separate
/// `usr`) is all caught at the same instant.
pub(crate) fn snapshot(ds: &str, snap: &str) -> Result<(), anyhow::Error>
{
	let full = format!("{ds}@{snap}");
	let out = Command::new(ZFS).args(["snapshot", "-r", &full]).output()?;
	if !out.status.success()
	{
		anyhow::bail!("zfs snapshot {full} failed: {}",
				String::from_utf8_lossy(&out.stderr).trim());
	}
	Ok(())
}



#[cfg(test)]
mod tests
{
	use super::{MountInfo, dataset_from, snap_name};
	use std::path::Path;

	fn mi(fstype: &str, on: &str, from: &str) -> MountInfo
	{
		MountInfo { fstype: fstype.into(), on: on.into(), from: from.into() }
	}

	#[test]
	fn dataset_root_only()
	{
		let jr = Path::new("/jj/jails/turn/root");

		// The dataset's own mountpoint: yes
		let m = mi("zfs", "/jj/jails/turn/root", "nvme1/jj/jails/turn/root");
		assert_eq!(dataset_from(&m, jr).as_deref(), Some("nvme1/jj/jails/turn/root"));

		// A subdir of some bigger dataset: no
		let m = mi("zfs", "/jj/jails/turn", "nvme1/jj/jails/turn");
		assert_eq!(dataset_from(&m, jr), None);

		// Not ZFS: no
		let m = mi("ufs", "/jj/jails/turn/root", "/dev/ada0p2");
		assert_eq!(dataset_from(&m, jr), None);
	}

	#[test]
	fn names()
	{
		assert_eq!(snap_name("15.1-RELEASE-p6", "2026-12-04_071500"),
				"rustdate_15.1-RELEASE-p6_2026-12-04_071500");
		assert_eq!(snap_name("15.1 RELEASE/p6", "x@y"),
				"rustdate_15.1_RELEASE_p6_x_y");
	}

	#[test]
	fn statfs_root()
	{
		// Just that the real syscall and field decoding work.
		let m = super::statfs(Path::new("/")).unwrap();
		assert_eq!(m.on, Path::new("/"));
		assert!(!m.fstype.is_empty() && !m.from.is_empty(), "{m:?}");
	}
}
