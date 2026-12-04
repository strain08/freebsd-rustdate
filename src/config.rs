//! Loading and dealing with freebsd-update.conf and runtime usage of its
//! bits.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::collections::HashSet;
use thiserror::Error;
use regex_lite::Regex;

use crate::components::Component;


#[derive(Debug)]
#[derive(derivative::Derivative)]
#[derivative(Default)]
pub struct Config
{
	/// Trusted keyprint
	pub(crate) keyprint: String,

	/// Server to fetch updates from
	// XXX This type seems like it could be better, but
	// hickory_resolver::Name From's String types, so...
	pub(crate) servername: String,

	/// Components to update
	pub(crate) components: HashSet<Component>,

	/// Paths to Ignore.  According to the docs, these are prefix matches
	/// (path component prefix?  Intra-file/path-name prefix?).  In
	/// implementation, they're anchored `grep -E` matches, so we'll go
	/// ahead and treat 'em like regexes I guess...
	pub(crate) ignore_paths: Vec<Regex>,

	/// Paths to Ignore in IDS mode.  For us, that's check-sys.
	pub(crate) ids_ignore_paths: Vec<Regex>,

	/// Paths to update only if the user hasn't changed them from our
	/// best guess at the upstream contents.
	pub(crate) update_if_unmodified: Vec<Regex>,

	/// Merge changes to matching files
	pub(crate) merge_changes: Vec<Regex>,

	/// Keep modifications to metadata (perms, owner, flags, etc)
	#[derivative(Default(value="true"))]
	pub(crate) keep_modified_metadata: bool,

	/// Notification email address for `cron` command.
	pub(crate) mailto: Option<String>,


	/// What dir we're working from
	#[derivative(Default(value="\"/\".into()"))]
	basedir: PathBuf,

	/// Where updates and temporary files are stored
	#[derivative(Default(value="\"/var/db/freebsd-update\".into()"))]
	workdir: PathBuf,

	/// Create a new boot environment when installing patches.  For a jail
	/// or `--basedir` tree that's the root of its own ZFS dataset, take a
	/// ZFS snapshot of it instead.
	#[derivative(Default(value="true"))]
	pub(crate) create_boot_env: bool,

	/// Alternate root database for boot environments.  This is required
	/// to set boot environments when the basedir is not `/`.
	///
	/// XXX This is just an idea, and isn't tested or supported.
	pub(crate) boot_env_root: Option<String>,

	/// May we create files that don't currently exist?  (AllowAdd)
	#[derivative(Default(value="true"))]
	pub(crate) allow_add: bool,

	/// May we delete files?  (AllowDelete)
	#[derivative(Default(value="true"))]
	pub(crate) allow_delete: bool,

	/// On upgrade, take Components exactly as given, rather than guessing
	/// which are installed.  (StrictComponents)
	pub(crate) strict_components: bool,

	/// Output verbosity.  (VerboseLevel)
	pub(crate) verbose_level: VerboseLevel,

	/// Back up the kernel before installing a new one.  (BackupKernel)
	#[derivative(Default(value="true"))]
	pub(crate) backup_kernel: bool,

	/// Where to back the kernel up to.  (BackupKernelDir)
	#[derivative(Default(value="\"/boot/kernel.old\".into()"))]
	pub(crate) backup_kernel_dir: PathBuf,

	/// Include *.debug / *.symbols in the kernel backup.
	/// (BackupKernelSymbolFiles)
	pub(crate) backup_kernel_symbol_files: bool,

	/// The jail we're operating on, if invoked with `--jail`.
	pub(crate) jail: Option<crate::util::jail::JailInfo>,
}


/// VerboseLevel values, as freebsd-update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum VerboseLevel
{
	/// Extra output (for us: `cron` always mails its output)
	Debug,
	/// No progress output
	NoStats,
	/// Normal, with progress output
	#[default]
	Stats,
}


impl Config
{
	// Some fields kept hidden so we can make sure they don't change from
	// under us, so we can cache derived bits.
	pub(crate) fn basedir(&self) -> &std::path::Path { &self.basedir }
	pub(crate) fn workdir(&self) -> &std::path::Path { &self.workdir }


	/// "Finalize" components.  This is a kinda one-off hack to remove
	/// the src component if the system doesn't seem to have src
	/// installed.  And it doesn't seem to consider "src/src" if that's
	/// given explicitly either.  A little hinky, but hey...
	pub(crate) fn finalize_components(&mut self)
	{
		// So if src _is_ apparently there, there's nothing to do
		let checkfile = self.basedir.join("usr/src/COPYRIGHT");
		if checkfile.is_file() { return; }
		let src_comp = "src".parse().unwrap();
		self.components.retain(|c| c != &src_comp);
	}
}


/// Problems loading config
#[derive(Debug)]
#[derive(Error)]
pub enum ConfigErr
{
	/// File I/O error of some sort
	#[error("Config file I/O error: {0}")]
	IO(#[from] std::io::Error),

	/// Syntax error in the config file
	#[error("Config file syntax error: {0}")]
	Syntax(String),

	/// Explicitly unsupported config params, because I have limited
	/// scope.
	#[error("Unsupported config: {0}")]
	Unsupported(String),

	/// Jail resolution error
	#[error("Jail resolution error: {0}")]
	Jail(String),
}



/// Load in the config, with appropriate overrides from command-line args
pub(crate) fn load_config_file(cfile: &Path, clargs: &crate::command::FrArgs)
		-> Result<Config, ConfigErr>
{
	// Load from the file
	let conf = std::fs::read(cfile)?;
	load_config(&conf, clargs)
}


/// Parse the config, with appropriate overrides from command-line args
pub(crate) fn load_config(conf: &[u8], clargs: &crate::command::FrArgs)
		-> Result<Config, ConfigErr>
{
	// Load from the file
	let mut conf = load(&conf)?;

	// If we're operating on a jail, resolve its path and use that as the
	// basedir.  This overrides any basedir given in the config or on
	// the command line.
	if let Some(jail) = &clargs.jail {
		let jinfo = crate::util::jail::resolve(jail)
				.map_err(|e| ConfigErr::Jail(e.to_string()))?;
		conf.basedir = jinfo.path.clone();
		conf.jail = Some(jinfo);
		apply_jail_defaults(&mut conf);
	}

	// And override from CL args as appropriate
	macro_rules! or {
		( $fld:ident ) => {
			conf.$fld = match &clargs.$fld {
				Some(x) => x.clone(),
				None    => conf.$fld,
			};
		};
		( $cfld:ident, $afld:ident ) => {
			conf.$cfld = match &clargs.$afld {
				Some(x) => x.clone(),
				None    => conf.$cfld,
			};
		};
	}
	if clargs.jail.is_none() {
		or!(basedir);
	}
	or!(workdir);
	or!(servername);

	// Normalize the basedir ("/x/", "/x//", "/x/." -> "/x"), so the same
	// tree always gets the same state dir (it's keyed on the path) and
	// "is this /" checks are reliable.
	conf.basedir = normalize_dir(&conf.basedir);


	Ok(conf)
}


/// Lexically tidy a dir path: drop trailing slashes, repeated slashes,
/// and "." components.  Doesn't touch ".." or symlinks (that would need
/// the filesystem, and could change which dir we mean).
fn normalize_dir(p: &Path) -> PathBuf
{
	let n: PathBuf = p.components().collect();
	match n.as_os_str().is_empty() {
		true  => p.to_path_buf(),
		false => n,
	}
}


/// Adjust the config for operating on a jail.
///
/// A jail runs on the host's kernel; nothing under its /boot is ever
/// used.  So we drop the kernel component (and any subcomponent of it),
/// and ignore everything under /boot (the world component also ships
/// loader bits there).  That keeps us from adding/updating/backing up
/// kernel files in the jail, and from treating a jail upgrade as needing
/// a reboot.  If you really want /boot maintained (e.g., the tree is a
/// disk image rather than a jail), use `--basedir` instead.
fn apply_jail_defaults(conf: &mut Config)
{
	use crate::components::BaseComponent;
	conf.components.retain(|c| c.comp != BaseComponent::Kernel);

	let boot = Regex::new("^/boot(/|$)").expect("I can rite regex");
	conf.ignore_paths.push(boot.clone());
	conf.ids_ignore_paths.push(boot);
}


// /// Parse out config from a file
// fn load_file(cfile: &Path) -> Result<Config, ConfigErr>
// {
// 	let conf = std::fs::read(cfile)?;
// 	load(&conf)
// }


/// Parse out a string of the config.
///
/// This follows freebsd-update's rules: anything after a `#` is a
/// comment; each line is whitespace-split (spaces or tabs, any number)
/// into a parameter name and its values; unknown parameters, invalid
/// values, and a single-valued parameter given twice are errors, reported
/// with the line they're on.
fn load(conf: &[u8]) -> Result<Config, ConfigErr>
{
	let mut config = Config::default();
	let mut seen: HashSet<Vec<u8>> = HashSet::new();

	for (lidx, inline) in conf.split(|c| *c == b'\n').enumerate()
	{
		// Discard any parts past a comment
		let line = inline.split(|c| *c == b'#').next().unwrap_or(&[]);

		let words: Vec<&[u8]> = line.split(|c| c.is_ascii_whitespace())
				.filter(|w| !w.is_empty()).collect();
		let (par, vals) = match words.split_first() {
			Some((p, v)) => (*p, v),
			None => continue,
		};

		if let Err(e) = load_param(&mut config, &mut seen, par, vals)
		{
			let lno = lidx + 1;
			let ltxt = String::from_utf8_lossy(inline);
			return Err(ConfigErr::Syntax(format!("line {lno}: {e}\n\
					==> {}", ltxt.trim_end())));
		}
	}

	Ok(config)
}


/// Apply one config line's parameter and values.
fn load_param(config: &mut Config, seen: &mut HashSet<Vec<u8>>,
		par: &[u8], vals: &[&[u8]]) -> Result<(), String>
{
	let pname = String::from_utf8_lossy(par).into_owned();

	// Some of the [u8] -> X conversions we use
	let stringify = |bytes: &[u8]| -> Result<String, String> {
		Ok(std::str::from_utf8(bytes)
				.map_err(|e| format!("{pname}: not UTF-8: {e}"))?.into())
	};
	let pathify = |bytes: &[u8]| -> PathBuf {
		use std::os::unix::ffi::OsStringExt;
		PathBuf::from(OsString::from_vec(bytes.to_vec()))
	};
	let regexify = |bytes: &[u8]| -> Result<Regex, String> {
		// Regex reallys wants str, so we convert.  These are all
		// documented as being anchored to start.
		let s = stringify(bytes)?;
		Regex::new(&format!("^{s}"))
				.map_err(|e| format!("{pname}: bad pattern '{s}': {e}"))
	};
	// freebsd-update takes [Yy][Ee][Ss] / [Nn][Oo]
	let boolify = |bytes: Option<&&[u8]>| -> Result<bool, String> {
		match bytes.map(|b| b.to_ascii_lowercase()).as_deref() {
			Some(b"yes") => Ok(true),
			Some(b"no")  => Ok(false),
			_ => Err(format!("{pname} must be yes or no")),
		}
	};

	// Parameters that take a list accumulate over repeated lines; the
	// rest may only be given once, as in freebsd-update.
	let listy = matches!(par, b"Components" | b"IgnorePaths"
			| b"IDSIgnorePaths" | b"UpdateIfUnmodified" | b"MergeChanges");
	if !listy && !seen.insert(par.to_vec())
	{
		return Err(format!("{pname} given more than once"));
	}

	// Single values take the first word; like freebsd-update, any more
	// are ignored.
	let first = vals.first();

	match par
	{
		b"KeyPrint" => config.keyprint = stringify(first.copied().unwrap_or(b""))?,
		b"ServerName" => config.servername = stringify(first.copied().unwrap_or(b""))?,
		b"MailTo" => if let Some(v) = first { config.mailto = Some(stringify(v)?) },
		b"BaseDir" => if let Some(v) = first { config.basedir = pathify(v) },
		b"WorkDir" => if let Some(v) = first { config.workdir = pathify(v) },

		b"Components" => {
			for comp in vals
			{
				let comp: Component = stringify(comp)?.parse()?;
				config.components.insert(comp);
			}
		},
		b"IgnorePaths" => for p in vals { config.ignore_paths.push(regexify(p)?) },
		b"IDSIgnorePaths" => for p in vals { config.ids_ignore_paths.push(regexify(p)?) },
		b"UpdateIfUnmodified" => for p in vals { config.update_if_unmodified.push(regexify(p)?) },
		b"MergeChanges" => for p in vals { config.merge_changes.push(regexify(p)?) },

		b"AllowAdd" => config.allow_add = boolify(first)?,
		b"AllowDelete" => config.allow_delete = boolify(first)?,
		b"KeepModifiedMetadata" => config.keep_modified_metadata = boolify(first)?,
		b"StrictComponents" => config.strict_components = boolify(first)?,
		b"CreateBootEnv" => config.create_boot_env = boolify(first)?,
		b"BackupKernel" => config.backup_kernel = boolify(first)?,
		b"BackupKernelSymbolFiles" => config.backup_kernel_symbol_files = boolify(first)?,

		b"BackupKernelDir" => {
			let d = stringify(first.copied().unwrap_or(b""))?;
			config.backup_kernel_dir = check_backup_kernel_dir(&d)?.into();
		},

		b"VerboseLevel" => {
			config.verbose_level = match first.map(|b| b.to_ascii_lowercase()).as_deref() {
				Some(b"debug")   => VerboseLevel::Debug,
				Some(b"nostats") => VerboseLevel::NoStats,
				Some(b"stats")   => VerboseLevel::Stats,
				_ => return Err(format!("{pname} must be debug, nostats, or stats")),
			};
		},

		// rustdate-only; kept as before.
		b"BootEnvRoot" => if let Some(v) = first {
			eprintln!("BootEnvRoot doesn't do anything...");
			config.boot_env_root = Some(stringify(v)?);
		},

		// freebsd-update accepts these in the config file too; we only
		// take them on the command line.
		b"TargetRelease" => return Err("TargetRelease isn't supported in the \
				config file; use `upgrade -r`".into()),
		b"SourceRelease" => return Err("SourceRelease isn't supported in the \
				config file; use --as-version".into()),
		b"TargetJail" => return Err("TargetJail isn't supported in the \
				config file; use --jail".into()),

		_ => return Err(format!("unknown parameter {pname}")),
	};

	Ok(())
}


/// freebsd-update's BackupKernelDir checks: non-empty, absolute, and not
/// one of a few system dirs that would be disastrous to wipe.
fn check_backup_kernel_dir(d: &str) -> Result<&str, String>
{
	match d {
		"" => Err("BackupKernelDir set to empty dir".into()),
		"/" | "/bin" | "/boot" | "/etc" | "/lib" | "/libexec" | "/sbin"
			| "/usr" | "/var"
			=> Err(format!("BackupKernelDir set to invalid path {d}")),
		d if !d.starts_with('/')
			=> Err(format!("BackupKernelDir ({d}) is not an absolute path")),
		d => Ok(d),
	}
}




#[cfg(test)]
mod tests
{
	use super::{load, load_config};

	// committer	Warner Losh <imp@FreeBSD.org>	2023-08-16 17:55:03 +0000
	// commit	d0b2dbfa0ecf2bbc9709efc5e20baf8e4b44bbbf
	const DEFCONF: &[u8] = br##"
# Trusted keyprint.  Changing this is a Bad Idea unless you've received
# a PGP-signed email from <security-officer@FreeBSD.org> telling you to
# change it and explaining why.
KeyPrint 800651ef4b4c71c27e60786d7b487188970f4b4169cc055784e21eb71d410cc5

# Server or server pool from which to fetch updates.  You can change
# this to point at a specific server if you want, but in most cases
# using a "nearby" server won't provide a measurable improvement in
# performance.
ServerName update.FreeBSD.org

# Components of the base system which should be kept updated.
Components src world kernel

# Example for updating the userland and the kernel source code only:
# Components src/base src/sys world

# Paths which start with anything matching an entry in an IgnorePaths
# statement will be ignored.
IgnorePaths /foo/bar

# Paths which start with anything matching an entry in an IDSIgnorePaths
# statement will be ignored by "freebsd-update IDS".
IDSIgnorePaths /usr/share/man/cat
IDSIgnorePaths /usr/share/man/whatis
IDSIgnorePaths /var/db/locate.database
IDSIgnorePaths /var/log

# Paths which start with anything matching an entry in an UpdateIfUnmodified
# statement will only be updated if the contents of the file have not been
# modified by the user (unless changes are merged; see below).
UpdateIfUnmodified /etc/ /var/ /root/ /.cshrc /.profile

# When upgrading to a new FreeBSD release, files which match MergeChanges
# will have any local changes merged into the version from the new release.
MergeChanges /etc/ /boot/device.hints

### Default configuration options:

# Directory in which to store downloaded updates and temporary
# files used by FreeBSD Update.
# WorkDir /var/db/freebsd-update

# Destination to send output of "freebsd-update cron" if an error
# occurs or updates have been downloaded.
# MailTo root

# Is FreeBSD Update allowed to create new files?
# AllowAdd yes

# Is FreeBSD Update allowed to delete files?
# AllowDelete yes

# If the user has modified file ownership, permissions, or flags, should
# FreeBSD Update retain this modified metadata when installing a new version
# of that file?
# KeepModifiedMetadata yes

# When upgrading between releases, should the list of Components be
# read strictly (StrictComponents yes) or merely as a list of components
# which *might* be installed of which FreeBSD Update should figure out
# which actually are installed and upgrade those (StrictComponents no)?
# StrictComponents no

# When installing a new kernel perform a backup of the old one first
# so it is possible to boot the old kernel in case of problems.
# BackupKernel yes

# If BackupKernel is enabled, the backup kernel is saved to this
# directory.
# BackupKernelDir /boot/kernel.old

# When backing up a kernel also back up debug symbol files?
# BackupKernelSymbolFiles no

# Create a new boot environment when installing patches
# CreateBootEnv yes
"##;

	#[test]
	fn default_parse()
	{
		let conf = load(DEFCONF).unwrap();

		let kp = "800651ef4b4c71c27e60786d7b487188970f4b4169cc055784e21eb71d410cc5";
		assert_eq!(conf.keyprint, kp);

		assert_eq!(conf.servername, "update.FreeBSD.org");

		let expected = ["src", "world", "kernel"].into_iter()
				.map(|c| c.parse().unwrap()).collect();
		assert_eq!(conf.components, expected);

		let mcc: &[String] = &[
			"^/etc/".into(),
			"^/boot/device.hints".into()
		];
		let mcstr: Vec<_> = conf.merge_changes.iter().map(|r| r.to_string())
				.collect();
		assert_eq!(conf.merge_changes.len(), 2, "2 MergeChanges");
		assert_eq!(mcstr, mcc);

		assert_eq!(conf.ignore_paths.len(), 1, "1 IgnorePaths");
		assert_eq!(conf.ignore_paths[0].to_string(), "^/foo/bar");

		assert_eq!(conf.update_if_unmodified.len(), 5, "5 UpIfUn's");
		assert_eq!(conf.update_if_unmodified[2].to_string(), "^/root/");

		// Default values
		use std::ffi::OsStr;
		assert_eq!(conf.basedir, OsStr::new("/"));
		assert_eq!(conf.workdir, OsStr::new("/var/db/freebsd-update"));
		assert_eq!(conf.create_boot_env, true);
		assert_eq!(conf.mailto, None);
	}

	#[test]
	fn component()
	{
		// Be sure component and subcomponent bits get parsed right
		let conf = b"Components src kernel/generic-dbg";
		let conf = load(conf).unwrap();

		let mut cstrs: Vec<String> = conf.components.iter()
				.map(|c| c.to_string()).collect();
		cstrs.sort_unstable();
		assert_eq!(cstrs.len(), 2, "2 components");
		assert_eq!(cstrs[0], "kernel/generic-dbg", "First is generic-dbg");
		assert_eq!(cstrs[1], "src", "Second is src");
	}

	#[test]
	fn workdir()
	{
		use std::ffi::OsStr;

		// Start with nothing, so we get default
		let cstr = b"";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.workdir, OsStr::new("/var/db/freebsd-update"));

		// Now set it to something
		let cstr = b"WorkDir /foo/bar";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.workdir, OsStr::new("/foo/bar"));
	}

	#[test]
	fn bootenv()
	{
		// Start with nothing, so we get default
		let cstr = b"";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.create_boot_env, true);

		// Now set it to something
		let cstr = b"CreateBootEnv no";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.create_boot_env, false);
	}

	#[test]
	fn bootenv_root()
	{
		// Start with nothing, so we get default
		let cstr = b"";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.boot_env_root, None);

		// Now set it to something
		let cstr = b"BootEnvRoot as/df";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.boot_env_root, Some("as/df".to_string()));
	}

	#[test]
	fn keepmodifiedmetadata()
	{
		// Start with nothing, so we get default
		let cstr = b"";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.keep_modified_metadata, true);

		// Now set it to something
		let cstr = b"KeepModifiedMetadata no";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.keep_modified_metadata, false);
	}


	#[test]
	fn mailto()
	{
		// Start with nothing, so we get default
		let cstr = b"";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.mailto, None);

		// Now set it to something
		let cstr = b"MailTo bob@your.uncle";
		let conf = load(cstr).unwrap();
		assert_eq!(conf.mailto, Some("bob@your.uncle".to_string()));
	}


	fn make_fake_clargs() -> crate::command::FrArgs
	{
		crate::command::FrArgs::default()
	}

	#[test]
	fn cli_override()
	{
		let mut args = make_fake_clargs();

		// Plain config
		let conf = load_config(DEFCONF, &args).unwrap();
		assert_eq!(conf.servername, "update.FreeBSD.org");

		// With override
		let dg = "downgrade.fREEbsd.org";
		args.servername = Some(dg.to_string());
		let conf = load_config(DEFCONF, &args).unwrap();
		assert_eq!(conf.servername, dg);
	}

	#[test]
	fn basedir_normalized()
	{
		use std::path::PathBuf;
		let mut args = make_fake_clargs();
		for (given, want) in [("/x/y/", "/x/y"), ("/x//y/.", "/x/y"),
				("/", "/"), ("//", "/"), ("/x/../y", "/x/../y")]
		{
			args.basedir = Some(given.into());
			let conf = load_config(b"", &args).unwrap();
			assert_eq!(conf.basedir, PathBuf::from(want), "{given}");
		}

		// From the config file too
		let conf = load_config(b"BaseDir /a/b/", &make_fake_clargs()).unwrap();
		assert_eq!(conf.basedir, PathBuf::from("/a/b"));
	}

	#[test]
	fn jail_basedir_conflict()
	{
		use clap::Parser as _;
		let r = crate::command::FrArgs::try_parse_from(
				["frd", "--jail", "j", "--basedir", "/x", "fetch"]);
		assert!(r.is_err());
		let r = crate::command::FrArgs::try_parse_from(
				["frd", "--jail", "j", "fetch"]);
		assert!(r.is_ok());
	}

	#[test]
	fn jail_defaults()
	{
		let mut conf = load(b"Components src world kernel/generic kernel\n\
				IgnorePaths /foo").unwrap();
		super::apply_jail_defaults(&mut conf);

		// No kernel left, everything else kept
		let mut cstrs: Vec<String> = conf.components.iter()
				.map(|c| c.to_string()).collect();
		cstrs.sort_unstable();
		assert_eq!(cstrs, ["src", "world"]);

		// /boot and everything under it ignored, for updates and check-sys
		for ign in [&conf.ignore_paths, &conf.ids_ignore_paths]
		{
			let m = |p: &str| ign.iter().any(|r| r.is_match(p));
			assert!(m("/boot"));
			assert!(m("/boot/kernel/kernel"));
			assert!(m("/boot/loader.efi"));
			assert!(!m("/bootstrap"));
			assert!(!m("/usr/boot"));
		}
		// Pre-existing ignores kept
		assert!(conf.ignore_paths.iter().any(|r| r.is_match("/foo/bar")));
	}

	#[test]
	fn allow_add_delete()
	{
		let conf = load(b"").unwrap();
		assert!(conf.allow_add && conf.allow_delete);

		let conf = load(b"AllowAdd no\nAllowDelete NO").unwrap();
		assert!(!conf.allow_add);
		assert!(!conf.allow_delete);
	}

	#[test]
	fn whitespace_and_case()
	{
		// Tabs and runs of spaces separate words; yes/no any case
		let conf = load(b"WorkDir\t \t/foo/bar  \n\
				Components\tsrc   world\n\
				KeepModifiedMetadata NO\n\
				StrictComponents Yes\n\
				CreateBootEnv\tno # trailing comment").unwrap();
		assert_eq!(conf.workdir, std::ffi::OsStr::new("/foo/bar"));
		assert_eq!(conf.components.len(), 2);
		assert!(!conf.keep_modified_metadata);
		assert!(conf.strict_components);
		assert!(!conf.create_boot_env);
	}

	#[test]
	fn bad_lines_are_errors()
	{
		// Unknown parameter, with its line number
		let e = load(b"KeyPrint abc\n\nNoSuchThing yes").unwrap_err().to_string();
		assert!(e.contains("line 3") && e.contains("NoSuchThing"), "{e}");

		// Bad boolean / verbose level
		assert!(load(b"AllowAdd maybe").is_err());
		assert!(load(b"KeepModifiedMetadata").is_err());
		assert!(load(b"VerboseLevel loud").is_err());

		// Single-valued given twice; lists accumulate fine
		assert!(load(b"WorkDir /a\nWorkDir /b").is_err());
		let conf = load(b"IgnorePaths /a\nIgnorePaths /b /c").unwrap();
		assert_eq!(conf.ignore_paths.len(), 3);

		// freebsd-update-only knobs get a pointer to our equivalent
		let e = load(b"TargetRelease 15.1-RELEASE").unwrap_err().to_string();
		assert!(e.contains("upgrade -r"), "{e}");
	}

	#[test]
	fn verbose_level()
	{
		use super::VerboseLevel as V;
		assert_eq!(load(b"").unwrap().verbose_level, V::Stats);
		assert_eq!(load(b"VerboseLevel NoStats").unwrap().verbose_level, V::NoStats);
		assert_eq!(load(b"VerboseLevel debug").unwrap().verbose_level, V::Debug);
	}

	#[test]
	fn backup_kernel()
	{
		let conf = load(b"").unwrap();
		assert!(conf.backup_kernel);
		assert_eq!(conf.backup_kernel_dir, std::path::PathBuf::from("/boot/kernel.old"));
		assert!(!conf.backup_kernel_symbol_files);

		let conf = load(b"BackupKernel no\nBackupKernelDir /boot/kbak\n\
				BackupKernelSymbolFiles yes").unwrap();
		assert!(!conf.backup_kernel);
		assert_eq!(conf.backup_kernel_dir, std::path::PathBuf::from("/boot/kbak"));
		assert!(conf.backup_kernel_symbol_files);

		// freebsd-update's guard rails
		for bad in ["/", "/boot", "/usr", "relative/dir"]
		{
			let c = format!("BackupKernelDir {bad}");
			assert!(load(c.as_bytes()).is_err(), "{bad}");
		}
	}
}
