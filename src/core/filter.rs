//! Various filtering of metadata bits.
//!
//! This doesn't fit nearly into Metadata methods, since it's a lot of
//! collating them together.
use std::path::{Path, PathBuf};
use std::collections::HashSet;

use crate::metadata::Metadata;

use regex_lite::Regex;


/// Results of a UpdateIfUnmodified/presence check
#[derive(Debug)]
pub(crate) struct ModifiedPresentRet
{
	/// Files to remove from all 3 Metadata sets
	files: HashSet<PathBuf>,

	/// Symlinks to remove from all 3 Metadata sets
	symlinks: HashSet<PathBuf>,

	/// Hardlinks to remove from all 3 Metadata sets
	hlinks: HashSet<PathBuf>,

	/// Dash lines to remove from cur
	dashes: HashSet<PathBuf>,
}


/// Figure out what needs to be done to collate together several Metadata
/// sets to handle UpdateIfUnmodified settings and DTRT for not-present
/// files.
///
/// UpdateIfUnmodified is really an exclusion; it would be better called
/// DontUpdateIfModified, since updating (overwriting) is the default
/// action.  So the goal is, if the cur entry doesn't match either old or
/// new, it's modified somehow, and we should leave it alone.  So that
/// means we should just go ahead and remove it from old/new/cur, so
/// later steps don't bother looking at it.
///
/// This apples straightforwardly to files; we just compare the hashes.
/// For symlinks, we compare the targets, which is what f-u.sh does too
/// (its comparison `value` field is the link target for a symlink).  For
/// hardlinks, we compare the targets, and just hope that everybody agrees
/// on which is the "file" and which is the "hardlink".  Dirs we don't do
/// anything with (f-u.sh nominally checks them, but their `value` is
/// empty, so a dir can never look "modified" anyway).
///
/// Then there's the "not-present" part of this check.  That looks at the
/// MetaDash lines in cur (files we looked for but didn't find).  If we
/// looked for it, that means it was either in old or new, so we checked
/// the current state.  So if it's in cur, but has no Dash entry in old,
/// that's a "Modification", and so we should DontUpdate it.  If it's
/// "new" in new, f-u will have put a dash entry in "old" to tell us it
/// was expected to not be present yet.
///
/// Returns the lists of paths to remove from files and hardlinks from
/// all 3, and dashes from cur.  Generally you'd just use this to pass
/// into apply_modified_present().
///
/// This corresponds to f-u.sh's fetch_filter_unmodified_notpresent().
pub(crate) fn modified_present(old: &Metadata, new: &Metadata,
		cur: &Metadata, uium: &[Regex], ignore: Option<&HashSet<&Path>>,
		cv_old: Option<&Metadata>)
		-> ModifiedPresentRet
{
	let mut files    = HashSet::new();
	let mut symlinks = HashSet::new();
	let mut hlinks   = HashSet::new();
	let mut dashes   = HashSet::new();

	// Handler for ignoring
	let doignore = |p: &Path| -> bool {
		match ignore {
			None => false,
			Some(ignores) => ignores.contains(p),
		}
	};

	// So first, pull out the paths that match UpdateIfUnmodified to make
	// our working copies.
	let uim_cur = cur.with_filter_paths_regexps(&uium);

	// dir, symlink, it's just the presence of the name.  But, if
	// neither old nor new contained it, we wouldn't have scanned it
	// anyway, so WTF are we checking??

	// files we compare the hashes
	uim_cur.files.iter().for_each(|(p, f)| {
		// Ignored?
		if doignore(p) { return; }

		let ch = Some(f.sha256);
		let oh = old.files.get(p).and_then(|tf| Some(tf.sha256));
		let nh = new.files.get(p).and_then(|tf| Some(tf.sha256));

		// If everything matches, there's nothing to do.
		if ch == oh || ch == nh { return; }

		// On upgrade we may have a cv_old too
		if let Some(cvo) = cv_old
		{
			let oh = cvo.files.get(p).and_then(|tf| Some(tf.sha256));
			if ch == oh { return; }
		}

		// Otherwise we clear 'em all out
		files.insert(p.to_path_buf());
	});

	// symlinks we compare the targets.  This mirrors the files handling
	// above, just keyed on the link target instead of a hash, and keeps
	// us honoring UpdateIfUnmodified for a locally-retargeted symlink the
	// way f-u.sh does (its `value` field is the target for a symlink).
	uim_cur.symlinks.iter().for_each(|(p, l)| {
		// Ignored?
		if doignore(p) { return; }

		let ct = Some(&l.target);
		let ot = old.symlinks.get(p).map(|tl| &tl.target);
		let nt = new.symlinks.get(p).map(|tl| &tl.target);

		// If everything matches, there's nothing to do.
		if ct == ot || ct == nt { return; }

		// On upgrade we may have a cv_old too
		if let Some(cvo) = cv_old
		{
			let ot = cvo.symlinks.get(p).map(|tl| &tl.target);
			if ct == ot { return; }
		}

		// Otherwise we clear 'em all out
		symlinks.insert(p.to_path_buf());
	});

	// hardlinks...  because of the way f-u.sh works, it tracks the
	// hashes, which means it'd find a diff based on that.  We don't,
	// 'cuz that would be stupid, so we should call it "not matching"
	// if the target is a file that we put in our rms I guess?
	uim_cur.hardlinks.iter().for_each(|(p, l)| {
		// Ignored?
		if doignore(p) { return; }

		// If it's present in either, then fine, move along
		if old.hardlinks.contains_key(p) { return; }
		if new.hardlinks.contains_key(p) { return; }

		// Is our target file in the files?  We're relying on
		// deterministically making he same choices as to which is the
		// file and which is the hardlink...  If it's not there, then
		// there's also nothing to do
		if !files.contains(&l.target)  { return; }

		// On upgrade we may have a cv_old too
		if let Some(cvo) = cv_old
		{
			if cvo.hardlinks.contains_key(p) { return; }
		}

		// Otherwise, we're killing it off.
		hlinks.insert(p.to_path_buf());
	});


	// Also any of the missing lines in _cur that aren't missing in
	// _old need to be cleared out.  This isn't actually related to
	// UpdateIfUnmodified, so it's kinda a quirk of f-u.sh that this
	// happens here...
	cur.dashes.iter().for_each(|p| {
		// If old or cv_old have a dash line for it, we know to do
		// nothing.
		if old.dashes.contains(p) { return; }
		if let Some(cvo) = cv_old
		{
			if cvo.dashes.contains(p) { return; }
		}

		// If it's not in old, there's nothing to do
		let found = false;
		let found = found || old.files.contains_key(p);
		let found = found || old.dirs.contains_key(p);
		let found = found || old.hardlinks.contains_key(p);
		let found = found || old.symlinks.contains_key(p);

		// XXX cv_old here too?  Unclear...

		// If we found it, it was a thing in old, which means we
		// "modified" things, so we want to keep our "modification" of
		// deleting it, so we keep it.  The logic in f-u.sh seems wrong
		// for this...
		if found { dashes.insert(p.to_path_buf()); }
	});


	ModifiedPresentRet {files, symlinks, hlinks, dashes}
}


/// Apply the results of modified_notpresent().  Usually you'd want to
/// pair these up.
///
/// Returns a collapset HashSet of the affected paths; this is mostly
/// only used to display to the user later.
pub(crate) fn apply_modified_present(mpret: ModifiedPresentRet,
		old: &mut Metadata, new: &mut Metadata, cur: &mut Metadata)
		-> HashSet<PathBuf>
{
	let mut ret = HashSet::new();

	// files: remove from all
	mpret.files.into_iter().for_each(|p| {
		old.files.remove(&p);
		new.files.remove(&p);
		cur.files.remove(&p);
		ret.insert(p);
	});

	// symlinks: remove from all
	mpret.symlinks.into_iter().for_each(|p| {
		old.symlinks.remove(&p);
		new.symlinks.remove(&p);
		cur.symlinks.remove(&p);
		ret.insert(p);
	});

	// hardlinks: remove from all
	mpret.hlinks.into_iter().for_each(|p| {
		old.hardlinks.remove(&p);
		new.hardlinks.remove(&p);
		cur.hardlinks.remove(&p);
		ret.insert(p);
	});

	// dashes: remove from new
	mpret.dashes.into_iter().for_each(|p| {
		new.files.remove(&p);
		new.dirs.remove(&p);
		new.hardlinks.remove(&p);
		new.symlinks.remove(&p);
		// f-u.sh doesn't include these in the 'modifiedfiles' output, so
		// we won't include it in our returns here either.  Which is a
		// little bad, since we're not updating a "modified" file, but
		// OTOH this is also how `f-u.sh fetch` fakes up its handling of
		// missing subcomponents....
		//ret.insert(p);
	});

	ret
}


/// AllowAdd / AllowDelete handling; f-u.sh's fetch_filter_allowadd() and
/// fetch_filter_allowdelete().
///
/// - AllowAdd no: anything we found missing on the system (a "-" in cur)
///   isn't created, so drop it from new.
/// - AllowDelete no: anything on the system with no entry of the same
///   path _and type_ in new isn't removed, so drop it from cur.
///
/// Returns how many entries each dropped.
pub(crate) fn allow_add_delete(cur: &mut Metadata, new: &mut Metadata,
		allow_add: bool, allow_delete: bool) -> (usize, usize)
{
	let mut nadd = 0;
	if !allow_add
	{
		let before = new.len();
		let missing: HashSet<PathBuf> = cur.dashes.iter().cloned().collect();
		new.remove_paths(&missing);
		nadd = before - new.len();
	}

	let mut ndel = 0;
	if !allow_delete
	{
		let before = cur.len();
		cur.files.retain(|p, _| new.files.contains_key(p));
		cur.dirs.retain(|p, _| new.dirs.contains_key(p));
		cur.symlinks.retain(|p, _| new.symlinks.contains_key(p));
		cur.hardlinks.retain(|p, _| new.hardlinks.contains_key(p));
		ndel = before - cur.len();
	}

	(nadd, ndel)
}


#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	fn allow_add_delete_filters()
	{
		use crate::metadata::{MetaFile, MetaDir};
		let file = |p: &str| MetaFile { path: p.into(), ..Default::default() };
		let dir = |p: &str| MetaDir { path: p.into(), ..Default::default() };

		// System: /a (file), /d (file that becomes a dir), /gone (file
		// dropped upstream), /new missing.  New: /a, /d as dir, /new.
		let mk_cur = || {
			let mut c = Metadata::default();
			for p in ["/a", "/d", "/gone"] { c.files.insert(p.into(), file(p)); }
			c.dashes.insert("/new".into());
			c
		};
		let mk_new = || {
			let mut n = Metadata::default();
			n.files.insert("/a".into(), file("/a"));
			n.dirs.insert("/d".into(), dir("/d"));
			n.files.insert("/new".into(), file("/new"));
			n
		};

		// Both allowed: untouched
		let (mut c, mut n) = (mk_cur(), mk_new());
		assert_eq!(allow_add_delete(&mut c, &mut n, true, true), (0, 0));
		assert_eq!((c.len(), n.len()), (4, 3));

		// AllowAdd no: /new isn't created
		let (mut c, mut n) = (mk_cur(), mk_new());
		assert_eq!(allow_add_delete(&mut c, &mut n, false, true), (1, 0));
		assert!(!n.files.contains_key(std::path::Path::new("/new")));

		// AllowDelete no: /gone stays, and so does file /d (same path,
		// different type: f-u.sh matches on path|type)
		let (mut c, mut n) = (mk_cur(), mk_new());
		assert_eq!(allow_add_delete(&mut c, &mut n, true, false), (0, 2));
		assert_eq!(c.files.keys().map(|p| p.to_str().unwrap()).collect::<Vec<_>>(),
				["/a"]);
	}
	use crate::metadata::MetaSymLink;

	fn slink(path: &str, target: &str) -> MetaSymLink
	{
		MetaSymLink {
			path: path.into(),
			target: target.into(),
			..Default::default()
		}
	}

	fn with_symlink(sl: MetaSymLink) -> Metadata
	{
		let mut m = Metadata::default();
		m.symlinks.insert(sl.path.clone(), sl);
		m
	}

	// A symlink under UpdateIfUnmodified whose target the user changed
	// locally (matching neither old nor new) should be treated as
	// modified and pulled out of all three sets, just like a modified
	// file would be.  f-u.sh does this via its generic value-field
	// comparison; we used to skip symlinks entirely and would thus
	// clobber a locally-retargeted link.
	#[test]
	fn uim_modified_symlink_is_ignored()
	{
		let uium = vec![Regex::new("^/etc/").unwrap()];

		let mut old = with_symlink(slink("/etc/foo", "/old/target"));
		let mut new = with_symlink(slink("/etc/foo", "/new/target"));
		let mut cur = with_symlink(slink("/etc/foo", "/user/target"));

		let mpret = modified_present(&old, &new, &cur, &uium, None, None);
		let modified = apply_modified_present(mpret,
				&mut old, &mut new, &mut cur);

		let p = PathBuf::from("/etc/foo");
		assert!(modified.contains(&p),
				"locally-changed symlink should be reported as modified");
		assert!(!new.symlinks.contains_key(&p),
				"modified symlink must be removed from new (not overwritten)");
		assert!(!old.symlinks.contains_key(&p));
		assert!(!cur.symlinks.contains_key(&p));
	}

	// A symlink whose current target still matches the old upstream
	// target is unmodified, so it should be left in place to be updated
	// to the new target normally.
	#[test]
	fn uim_unmodified_symlink_is_kept()
	{
		let uium = vec![Regex::new("^/etc/").unwrap()];

		let mut old = with_symlink(slink("/etc/foo", "/old/target"));
		let mut new = with_symlink(slink("/etc/foo", "/new/target"));
		let mut cur = with_symlink(slink("/etc/foo", "/old/target"));

		let mpret = modified_present(&old, &new, &cur, &uium, None, None);
		let modified = apply_modified_present(mpret,
				&mut old, &mut new, &mut cur);

		let p = PathBuf::from("/etc/foo");
		assert!(modified.is_empty(),
				"unmodified symlink should not be flagged");
		assert!(new.symlinks.contains_key(&p),
				"unmodified symlink should stay in new for normal update");
	}

	// A symlink matching the cv_old (veryold) target is also unmodified;
	// this mirrors the file handling on the upgrade path.
	#[test]
	fn uim_symlink_matching_veryold_is_kept()
	{
		let uium = vec![Regex::new("^/etc/").unwrap()];

		let mut old = with_symlink(slink("/etc/foo", "/old/target"));
		let mut new = with_symlink(slink("/etc/foo", "/new/target"));
		let mut cur = with_symlink(slink("/etc/foo", "/veryold/target"));
		let cv_old  = with_symlink(slink("/etc/foo", "/veryold/target"));

		let mpret = modified_present(&old, &new, &cur, &uium,
				None, Some(&cv_old));
		let modified = apply_modified_present(mpret,
				&mut old, &mut new, &mut cur);

		assert!(modified.is_empty(),
				"symlink matching veryold target should not be flagged");
	}
}
