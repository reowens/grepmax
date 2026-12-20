//! `src/lib/index/file-policy.ts`: `ProjectFilePolicy`, which decides whether
//! a path is indexed (files) or entered (directories). Node's methods are
//! async; these are synchronous and give the same answers. Node's
//! `loadedScopes` fills when a scope's read promise settles; here a scope is
//! loaded the moment it is read.

use super::gitignore::Ignore;
use super::node_path::{basename, dirname, is_path_within, join, relative, resolve, to_slash};
use super::patterns::{MAX_FILE_SIZE_BYTES, OPT_IN_PATTERNS, is_indexable_file, is_opt_in_file, root_ignore_patterns};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::Metadata;
use std::io::ErrorKind;

#[derive(Debug)]
pub enum FileStatus {
    Indexable(Metadata),
    Excluded(&'static str),
    Missing,
    Error { error: String, protected_path: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirStatus {
    Traverse,
    Excluded(&'static str),
    Missing,
    Error { error: String, protected_path: String },
}

pub const DEFAULT_IGNORE_POLICY: &str = "default ignore policy";
pub const PROJECT_IGNORE_POLICY: &str = "project ignore policy";

struct Scope {
    dir: String,
    filter: Option<Ignore>,
    rules: String,
}

/// `IgnorePolicyReadError`: a policy file under `protected_path` could not be read.
#[derive(Debug, Clone)]
pub struct IgnorePolicyReadError {
    pub protected_path: String,
    pub cause: String,
}

enum Classified {
    Present { meta: Metadata, resolved: String },
    Excluded(&'static str),
    Missing,
    Error { error: String, protected_path: String },
}

pub struct ProjectFilePolicy {
    pub project_root: String,
    canonical_root: RefCell<Option<String>>,
    root_filter: Ignore,
    /// The defaults without the opt-in type patterns (`OPT_IN_PATTERNS`).
    /// A file the full defaults ignore but this does not is ignored only for
    /// its type, which the project may re-include.
    /// Built on first use: most projects never check an opt-in file.
    root_filter_base: std::cell::OnceCell<Ignore>,
    root_patterns: Vec<String>,
    ignore_files: Vec<String>,
    scopes: RefCell<HashMap<String, std::rc::Rc<Scope>>>,
}

fn realpath(p: &str) -> std::io::Result<String> {
    super::node_path::realpath(p)
}

fn io_message(e: &std::io::Error) -> String {
    e.to_string()
}

impl ProjectFilePolicy {
    pub fn new(project_root: &str) -> Self {
        Self::with_options(project_root, &[], None)
    }

    pub fn with_options(project_root: &str, additional_patterns: &[&str], ignore_files: Option<Vec<String>>) -> Self {
        let project_root = resolve(project_root);
        let canonical_root = realpath(&project_root).ok();
        let mut root_filter = Ignore::new();
        let mut patterns: Vec<&str> = root_ignore_patterns();
        patterns.extend_from_slice(additional_patterns);
        root_filter.add_list(&patterns);
        let root_patterns: Vec<String> = patterns.iter().map(|p| p.to_string()).collect();
        ProjectFilePolicy {
            project_root,
            canonical_root: RefCell::new(canonical_root),
            root_filter,
            root_filter_base: std::cell::OnceCell::new(),
            root_patterns,
            ignore_files: ignore_files.unwrap_or_else(|| vec![".gitignore".into(), ".gmaxignore".into()]),
            scopes: RefCell::new(HashMap::new()),
        }
    }

    pub fn is_policy_file(&self, abs_path: &str) -> bool {
        let b = basename(abs_path);
        b == super::private::MARKER || b == crate::storage::MARKER || self.ignore_files.iter().any(|f| f == b)
    }

    pub fn invalidate_ignore_cache(&self) {
        self.scopes.borrow_mut().clear();
    }

    pub fn is_lexically_contained(&self, abs_path: &str) -> bool {
        is_path_within(&self.project_root, &resolve(abs_path))
    }

    pub fn normalize_event_path(&self, abs_path: &str) -> Option<String> {
        let resolved = resolve(abs_path);
        if self.is_lexically_contained(&resolved) {
            return Some(resolved);
        }
        let canonical = self.canonical_root.borrow().clone()?;
        if !is_path_within(&canonical, &resolved) {
            return None;
        }
        Some(join(&self.project_root, &relative(&canonical, &resolved)))
    }

    fn rel(&self, abs_path: &str) -> String {
        to_slash(relative(&self.project_root, abs_path))
    }

    /// `isIgnoredByLoadedPolicy`: defaults plus scopes already read; never
    /// touches the filesystem.
    pub fn is_ignored_by_loaded_policy(&self, abs_path: &str, is_directory: bool) -> bool {
        let resolved = resolve(abs_path);
        if !self.is_lexically_contained(&resolved) {
            return true;
        }
        let root_relative = self.rel(&resolved);
        if root_relative.is_empty() {
            return false;
        }
        let suffix = if is_directory { "/" } else { "" };
        let scopes = self.scopes.borrow();
        if self.root_filter.ignores(&format!("{root_relative}{suffix}")) {
            let loaded: Vec<&Scope> =
                self.scope_directories(&dirname(&resolved)).iter().filter_map(|d| scopes.get(d).map(|s| &**s)).collect();
            if !self.opted_in(&resolved, &root_relative, is_directory, &loaded) {
                return true;
            }
        }
        for dir in self.scope_directories(&dirname(&resolved)) {
            let Some(scope) = scopes.get(&dir) else { continue };
            let Some(filter) = &scope.filter else { continue };
            let relative = to_slash(relative(&scope.dir, &resolved));
            if !relative.is_empty() && filter.ignores(&format!("{relative}{suffix}")) {
                return true;
            }
        }
        false
    }

    /// A file the defaults ignore only for its opt-in type, which the
    /// project's own rules re-include (`!*.txt`): the last scope with a rule
    /// matching the file decides, as in git.
    fn base_ignores(&self, path: &str) -> bool {
        self.root_filter_base
            .get_or_init(|| {
                let base: Vec<&str> =
                    self.root_patterns.iter().map(String::as_str).filter(|p| !OPT_IN_PATTERNS.contains(p)).collect();
                let mut filter = Ignore::new();
                filter.add_list(&base);
                filter
            })
            .ignores(path)
    }

    fn opted_in(&self, abs_path: &str, root_relative: &str, is_directory: bool, scopes: &[&Scope]) -> bool {
        if is_directory || !is_opt_in_file(abs_path) || self.base_ignores(root_relative) {
            return false;
        }
        let mut opted = false;
        for scope in scopes {
            let Some(filter) = &scope.filter else { continue };
            let relative = to_slash(relative(&scope.dir, abs_path));
            if relative.is_empty() {
                continue;
            }
            if filter.reincludes(&relative) {
                opted = true;
            } else if filter.ignores(&relative) {
                opted = false;
            }
        }
        opted
    }

    /// `ignoreRules(dir)`: one directory's own policy files, joined by "\n".
    pub fn ignore_rules(&self, dir: &str) -> Result<String, IgnorePolicyReadError> {
        if super::private::blocked(dir) {
            return Ok(String::new());
        }
        Ok(self.load_ignore_scope(&resolve(dir))?.rules.clone())
    }

    fn load_ignore_scope(&self, dir: &str) -> Result<std::rc::Rc<Scope>, IgnorePolicyReadError> {
        if let Some(s) = self.scopes.borrow().get(dir) {
            return Ok(s.clone());
        }
        let mut filter: Option<Ignore> = None;
        let mut rules: Vec<String> = Vec::new();
        for name in &self.ignore_files {
            match std::fs::read(join(dir, name)) {
                Ok(bytes) => {
                    let content = String::from_utf8_lossy(&bytes).into_owned();
                    filter.get_or_insert_with(Ignore::new).add(&content);
                    rules.push(content);
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(IgnorePolicyReadError { protected_path: dir.to_string(), cause: io_message(&e) });
                }
            }
        }
        let scope = std::rc::Rc::new(Scope { dir: dir.to_string(), filter, rules: rules.join("\n") });
        self.scopes.borrow_mut().insert(dir.to_string(), scope.clone());
        Ok(scope)
    }

    fn scope_directories(&self, through_dir: &str) -> Vec<String> {
        let rel = to_slash(relative(&self.project_root, through_dir));
        if rel.is_empty() {
            return vec![self.project_root.clone()];
        }
        let mut dirs = vec![self.project_root.clone()];
        let mut current = self.project_root.clone();
        for part in rel.split('/').filter(|p| !p.is_empty()) {
            current = join(&current, part);
            dirs.push(current.clone());
        }
        dirs
    }

    fn classify_path(&self, abs_path: &str) -> Classified {
        let resolved = resolve(abs_path);
        if !self.is_lexically_contained(&resolved) {
            return Classified::Excluded("outside project root");
        }
        let fail = |e: std::io::Error, resolved: &str| {
            if e.kind() == ErrorKind::NotFound {
                Classified::Missing
            } else {
                Classified::Error { error: io_message(&e), protected_path: resolved.to_string() }
            }
        };
        let stat = match std::fs::symlink_metadata(&resolved) {
            Ok(s) => s,
            Err(e) => return fail(e, &resolved),
        };
        let is_root = resolved == self.project_root;
        if stat.file_type().is_symlink() && !is_root {
            return Classified::Excluded("symbolic link");
        }
        let canonical = match realpath(&resolved) {
            Ok(c) => c,
            Err(e) => return fail(e, &resolved),
        };
        if self.canonical_root.borrow().is_none() {
            match realpath(&self.project_root) {
                Ok(c) => *self.canonical_root.borrow_mut() = Some(c),
                Err(e) => return fail(e, &resolved),
            }
        }
        let canonical_root = self.canonical_root.borrow().clone().unwrap_or_default();
        let expected = join(&canonical_root, &relative(&self.project_root, &resolved));
        if canonical != expected {
            return Classified::Excluded("symlinked ancestor");
        }
        let meta = if is_root && stat.file_type().is_symlink() {
            match std::fs::metadata(&resolved) {
                Ok(m) => m,
                Err(e) => return fail(e, &resolved),
            }
        } else {
            stat
        };
        // Recheck even when a watcher's ignore scopes are already cached.
        let blocked = if meta.is_dir() {
            super::private::protected(&resolved, &canonical)
        } else {
            super::private::protected(&dirname(&resolved), &dirname(&canonical))
        };
        match blocked {
            Ok(true) => return Classified::Excluded(super::private::REFUSAL),
            Err(e) => return fail(e, &resolved),
            Ok(false) => {}
        }
        Classified::Present { meta, resolved }
    }

    fn ignored_by_policy(
        &self,
        abs_path: &str,
        is_directory: bool,
        load_through_dir: &str,
        include_last_scope: bool,
    ) -> Result<Option<&'static str>, IgnorePolicyReadError> {
        let root_relative = self.rel(abs_path);
        let root_test = if is_directory { format!("{root_relative}/") } else { root_relative.clone() };
        let default_ignored = !root_relative.is_empty() && self.root_filter.ignores(&root_test);
        // A file ignored only for an opt-in type is checked against the
        // project's own rules below; everything else stops here.
        if default_ignored && (is_directory || !is_opt_in_file(abs_path) || self.base_ignores(&root_test)) {
            return Ok(Some(DEFAULT_IGNORE_POLICY));
        }
        let dirs = self.scope_directories(load_through_dir);
        // Node loads every scope (Promise.all) before testing any of them,
        // so a read error anywhere wins over an earlier scope's match.
        let mut scopes = Vec::with_capacity(dirs.len());
        let mut first_error = None;
        for dir in &dirs {
            match self.load_ignore_scope(dir) {
                Ok(s) => scopes.push(s),
                Err(e) => {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }
        if let Some(e) = first_error {
            return Err(e);
        }
        let n = if include_last_scope { scopes.len() } else { scopes.len().saturating_sub(1) };
        if default_ignored {
            let loaded: Vec<&Scope> = scopes[..n].iter().map(|s| &**s).collect();
            if !self.opted_in(abs_path, &root_relative, is_directory, &loaded) {
                return Ok(Some(DEFAULT_IGNORE_POLICY));
            }
        }
        for scope in &scopes[..n] {
            let Some(filter) = &scope.filter else { continue };
            let relative = to_slash(relative(&scope.dir, abs_path));
            if relative.is_empty() {
                continue;
            }
            let test = if is_directory { format!("{relative}/") } else { relative };
            if filter.ignores(&test) {
                return Ok(Some(PROJECT_IGNORE_POLICY));
            }
        }
        Ok(None)
    }

    pub fn classify_file(&self, abs_path: &str) -> FileStatus {
        self.classify_candidate(abs_path, false)
    }

    /// File eligibility only. Callers still need an explicit owner request
    /// for this registered root. Never used by source walks or watchers.
    pub fn classify_pdf_candidate(&self, abs_path: &str) -> FileStatus {
        self.classify_candidate(abs_path, true)
    }

    fn classify_candidate(&self, abs_path: &str, pdf: bool) -> FileStatus {
        if self.is_policy_file(abs_path) {
            return FileStatus::Excluded("ignore policy file");
        }
        let (meta, resolved) = match self.classify_path(abs_path) {
            Classified::Present { meta, resolved } => (meta, resolved),
            Classified::Excluded(r) => return FileStatus::Excluded(r),
            Classified::Missing => return FileStatus::Missing,
            Classified::Error { error, protected_path } => return FileStatus::Error { error, protected_path },
        };
        if !meta.is_file() {
            return FileStatus::Excluded("not a regular file");
        }
        if pdf && realpath(&self.project_root).as_deref().ok() != Some(self.project_root.as_str()) {
            return FileStatus::Excluded("ambiguous PDF root");
        }
        match self.ignored_by_policy(&resolved, false, &dirname(&resolved), true) {
            Ok(Some(reason)) => return FileStatus::Excluded(reason),
            Ok(None) => {}
            Err(e) => return FileStatus::Error { error: e.cause, protected_path: e.protected_path },
        }
        if pdf {
            let ext = std::path::Path::new(&resolved).extension().and_then(|e| e.to_str());
            if !ext.is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
                return FileStatus::Excluded("not a PDF");
            }
            if meta.len() == 0 || meta.len() > super::patterns::MAX_PDF_BYTES {
                return FileStatus::Excluded("invalid PDF size");
            }
            return FileStatus::Indexable(meta);
        }
        if !is_indexable_file(&resolved, meta.len()) {
            return FileStatus::Excluded("non-indexable file");
        }
        if meta.len() == 0 || meta.len() > MAX_FILE_SIZE_BYTES {
            return FileStatus::Excluded("invalid file size");
        }
        FileStatus::Indexable(meta)
    }

    pub fn classify_directory(&self, abs_path: &str) -> DirStatus {
        let (meta, resolved) = match self.classify_path(abs_path) {
            Classified::Present { meta, resolved } => (meta, resolved),
            Classified::Excluded(r) => return DirStatus::Excluded(r),
            Classified::Missing => return DirStatus::Missing,
            Classified::Error { error, protected_path } => return DirStatus::Error { error, protected_path },
        };
        if !meta.is_dir() {
            return DirStatus::Excluded("not a directory");
        }
        match self.ignored_by_policy(&resolved, true, &resolved, false) {
            Ok(Some(reason)) => DirStatus::Excluded(reason),
            Ok(None) => DirStatus::Traverse,
            Err(e) => DirStatus::Error { error: e.cause, protected_path: e.protected_path },
        }
    }
}

#[cfg(test)]
mod pdf_tests {
    use super::*;
    use std::fs;

    #[test]
    fn pdf_candidates_are_separate_from_source_walks_and_honor_exclusions() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let name = |rel: &str| root.join(rel).to_str().unwrap().to_owned();
        fs::create_dir(name("reports")).unwrap();
        fs::create_dir(name("store")).unwrap();
        fs::write(name(".gmaxignore"), "ignored.pdf\n").unwrap();
        for rel in ["reports/labs.PDF", "ignored.pdf", "notes.ts", "store/report.pdf"] {
            fs::write(name(rel), "synthetic").unwrap();
        }
        fs::File::create(name("empty.pdf")).unwrap();
        fs::File::create(name("large.pdf")).unwrap().set_len(super::super::patterns::MAX_PDF_BYTES + 1).unwrap();
        let policy = ProjectFilePolicy::new(root.to_str().unwrap());
        let candidate = |rel: &str| policy.classify_pdf_candidate(&name(rel));
        assert!(matches!(policy.classify_file(&name("reports/labs.PDF")), FileStatus::Excluded(_)));
        assert!(matches!(candidate("reports/labs.PDF"), FileStatus::Indexable(_)));
        for rel in ["ignored.pdf", "empty.pdf", "large.pdf", "notes.ts"] {
            assert!(matches!(candidate(rel), FileStatus::Excluded(_)));
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(name("reports/labs.PDF"), name("alias.pdf")).unwrap();
            assert!(matches!(candidate("alias.pdf"), FileStatus::Excluded(_)));
        }
        fs::write(name("reports/.gmax-private"), "").unwrap();
        fs::write(name("store/.gmax-protected-store"), "").unwrap();
        assert!(matches!(candidate("reports/labs.PDF"), FileStatus::Excluded(_)));
        assert!(matches!(candidate("store/report.pdf"), FileStatus::Excluded(_)));
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod opt_in_tests {
    use super::*;
    use std::fs;

    fn scratch(files: &[&str], gmaxignore: Option<&str>) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        for rel in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "synthetic text").unwrap();
        }
        if let Some(rules) = gmaxignore {
            fs::write(root.join(".gmaxignore"), rules).unwrap();
        }
        root
    }

    const FILES: &[&str] = &[
        "notes/visit.txt",
        "notes/labs.CSV",
        "mail/reply.eml",
        "notes/app.log",
        "secrets.txt",
        "node_modules/pkg/readme.txt",
        "fixtures/sample.txt",
        "keep/drop.txt",
    ];

    fn indexed(root: &std::path::Path, rel: &str) -> bool {
        let policy = ProjectFilePolicy::new(root.to_str().unwrap());
        let file = matches!(policy.classify_file(root.join(rel).to_str().unwrap()), FileStatus::Indexable(_));
        // The watcher's cached answer must agree once the scopes are loaded.
        let loaded = !policy.is_ignored_by_loaded_policy(root.join(rel).to_str().unwrap(), false);
        assert_eq!(file, loaded, "{rel}: classify_file and the loaded policy disagree");
        file
    }

    #[test]
    fn opt_in_types_stay_off_without_a_reinclude() {
        let root = scratch(FILES, None);
        for rel in FILES {
            assert!(!indexed(&root, rel), "{rel} indexed with no opt-in");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_reinclude_turns_on_only_that_type_and_never_other_defaults() {
        let root = scratch(FILES, Some("!*.txt\n!*.csv\n!*.eml\n!*.log\n!node_modules\nkeep/drop.txt\n"));
        for rel in ["notes/visit.txt", "notes/labs.CSV", "mail/reply.eml"] {
            assert!(indexed(&root, rel), "{rel} not indexed after opt-in");
        }
        // Not an opt-in type, another default pattern, an ignored folder,
        // and a later project rule all keep the file out.
        for rel in ["notes/app.log", "secrets.txt", "node_modules/pkg/readme.txt", "fixtures/sample.txt", "keep/drop.txt"] {
            assert!(!indexed(&root, rel), "{rel} indexed");
        }
        let policy = ProjectFilePolicy::new(root.to_str().unwrap());
        assert!(matches!(policy.classify_directory(root.join("node_modules").to_str().unwrap()), DirStatus::Excluded(_)));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_nested_ignore_file_can_take_the_opt_in_back() {
        let root = scratch(FILES, Some("!*.txt\n"));
        fs::write(root.join("notes/.gmaxignore"), "*.txt\n").unwrap();
        assert!(!indexed(&root, "notes/visit.txt"));
        assert!(indexed(&root, "keep/drop.txt"));
        fs::remove_dir_all(root).unwrap();
    }
}
