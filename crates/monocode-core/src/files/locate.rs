//! Recover a file link that names the wrong directory.
//!
//! Agents often cite a file by its bare name (`mobile_host.rs`) or by a path
//! relative to a different folder than the one Monocode resolves against. The
//! link then points at a path that does not exist and the editor reports
//! "No such file or directory". When exactly one project file matches what the
//! link says, that file is what was meant.
use super::{list_project_files_sync_cancellable, ProjectFile};
use crate::scm::expand_home;
use std::path::{Component, Path};
use std::sync::atomic::AtomicBool;

/// Find the project file a missing `missing` path most likely refers to.
///
/// `missing` is the already-resolved absolute path. The lookup only applies to
/// paths inside `cwd`, and only returns a file when the match is unambiguous:
///
/// * the link's trailing directories plus file name (at least two components)
///   match exactly one project file, or
/// * the link is just a file name placed directly in `cwd` and exactly one
///   project file has that name.
///
/// A bare name deeper in the tree is not recovered: a deleted `src/old/util.rs`
/// must not silently open some other `util.rs`.
///
/// Synchronous and potentially slow on a large tree; call from a background
/// task.
pub fn locate_missing_file(
    cwd: &str,
    missing: &str,
    cancel: Option<&AtomicBool>,
) -> Option<String> {
    if super::remote::is_remote(Path::new(cwd)) || super::remote::is_remote(Path::new(missing)) {
        return None;
    }
    let root = expand_home(Path::new(cwd));
    let relative = Path::new(missing).strip_prefix(&root).ok()?;
    let wanted: Vec<String> = relative
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => name.to_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let files = list_project_files_sync_cancellable(cwd, cancel).ok()?;
    best_match(&files, &wanted)
}

fn best_match(files: &[ProjectFile], wanted: &[String]) -> Option<String> {
    let name = wanted.last()?;
    let same_name: Vec<(&ProjectFile, Vec<&str>)> = files
        .iter()
        .filter(|file| &file.name == name)
        .map(|file| (file, file.relative.split('/').collect()))
        .collect();
    // Longest shared tail first. An ambiguous longer tail stops the search:
    // a shorter tail can only match more files, never fewer.
    for length in (2..=wanted.len()).rev() {
        let tail = &wanted[wanted.len() - length..];
        let mut hits = same_name.iter().filter(|(_, parts)| {
            parts.len() >= length
                && parts[parts.len() - length..]
                    .iter()
                    .zip(tail)
                    .all(|(have, want)| *have == want.as_str())
        });
        match (hits.next(), hits.next()) {
            (None, _) => continue,
            (Some((file, _)), None) => return Some(file.path.clone()),
            _ => return None,
        }
    }
    if wanted.len() == 1 && same_name.len() == 1 {
        return Some(same_name[0].0.path.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(paths: &[&str]) -> (tempfile::TempDir, String) {
        let temp = tempfile::tempdir().unwrap();
        for path in paths {
            let full = temp.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, "x").unwrap();
        }
        let root = temp.path().to_str().unwrap().to_owned();
        (temp, root)
    }
    fn join(root: &str, relative: &str) -> String {
        format!("{root}/{relative}")
    }

    #[test]
    fn bare_name_in_the_workspace_root_finds_the_one_file_with_that_name() {
        let (_temp, root) = tree(&["app/crates/gpui/src/shell/mobile_host.rs", "app/other.rs"]);
        assert_eq!(
            locate_missing_file(&root, &join(&root, "mobile_host.rs"), None),
            Some(join(&root, "app/crates/gpui/src/shell/mobile_host.rs"))
        );
    }

    #[test]
    fn a_path_relative_to_a_nested_folder_finds_its_real_location() {
        let (_temp, root) = tree(&["app/crates/gpui/src/lib.rs", "app/crates/core/src/lib.rs"]);
        assert_eq!(
            locate_missing_file(&root, &join(&root, "crates/gpui/src/lib.rs"), None),
            Some(join(&root, "app/crates/gpui/src/lib.rs"))
        );
    }

    #[test]
    fn a_wrong_leading_folder_still_matches_on_the_remaining_tail() {
        let (_temp, root) = tree(&["app/crates/gpui/src/lib.rs"]);
        assert_eq!(
            locate_missing_file(&root, &join(&root, "wrong/gpui/src/lib.rs"), None),
            Some(join(&root, "app/crates/gpui/src/lib.rs"))
        );
    }

    #[test]
    fn ambiguous_matches_are_not_guessed() {
        let (_temp, root) = tree(&["a/mod.rs", "b/mod.rs"]);
        assert_eq!(
            locate_missing_file(&root, &join(&root, "mod.rs"), None),
            None
        );
        let (_temp, root) = tree(&["a/x/mod.rs", "b/x/mod.rs"]);
        assert_eq!(
            locate_missing_file(&root, &join(&root, "x/mod.rs"), None),
            None
        );
    }

    #[test]
    fn a_deleted_file_does_not_open_a_same_named_file_elsewhere() {
        let (_temp, root) = tree(&["src/new/util.rs"]);
        assert_eq!(
            locate_missing_file(&root, &join(&root, "src/old/util.rs"), None),
            None
        );
    }

    #[test]
    fn nothing_is_recovered_for_missing_names_or_paths_outside_the_workspace() {
        let (_temp, root) = tree(&["src/main.rs"]);
        assert_eq!(
            locate_missing_file(&root, &join(&root, "nope.rs"), None),
            None
        );
        assert_eq!(
            locate_missing_file(&root, "/somewhere/else/main.rs", None),
            None
        );
        assert_eq!(
            locate_missing_file(&root, "remote://env/main.rs", None),
            None
        );
    }
}
