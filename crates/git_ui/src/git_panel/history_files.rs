use collections::{BTreeMap, HashMap, HashSet};
use git::{
    Oid,
    repository::{CommitFileStatus, RepoPath},
};

use super::CommitHistoryEntry;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct HistoryFile {
    pub path: RepoPath,
    pub status: CommitFileStatus,
}

pub(super) enum HistoryFileState {
    Loading(u64),
    Loaded {
        files: Vec<HistoryFile>,
        shallow: bool,
    },
    Error(String),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum HistoryRow {
    Commit {
        index: usize,
        sha: Oid,
    },
    Directory {
        sha: Oid,
        path: String,
        name: String,
        depth: usize,
        collapsed: bool,
    },
    File {
        sha: Oid,
        file: HistoryFile,
        depth: usize,
    },
    Message {
        sha: Oid,
        text: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum HistorySelection {
    Commit(Oid),
    Directory(Oid, String),
    File(Oid, RepoPath),
    Message(Oid),
}

impl HistorySelection {
    pub(super) fn sha(&self) -> Oid {
        match self {
            Self::Commit(sha)
            | Self::Directory(sha, _)
            | Self::File(sha, _)
            | Self::Message(sha) => *sha,
        }
    }
}

impl HistoryRow {
    pub(super) fn same_layout_row(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Commit { sha, .. }, Self::Commit { sha: other_sha, .. }) => sha == other_sha,
            _ => self == other,
        }
    }

    pub(super) fn selection(&self) -> HistorySelection {
        match self {
            Self::Commit { sha, .. } => HistorySelection::Commit(*sha),
            Self::Directory { sha, path, .. } => HistorySelection::Directory(*sha, path.clone()),
            Self::File { sha, file, .. } => HistorySelection::File(*sha, file.path.clone()),
            Self::Message { sha, .. } => HistorySelection::Message(*sha),
        }
    }
}

pub(super) fn selected_row_index(
    rows: &[HistoryRow],
    selection: &HistorySelection,
) -> Option<usize> {
    rows.iter()
        .position(|row| row.selection() == *selection)
        .or_else(|| {
            rows.iter().position(
                |row| matches!(row, HistoryRow::Commit { sha, .. } if *sha == selection.sha()),
            )
        })
}

#[derive(Default)]
struct HistoryTreeNode<'a> {
    files: Vec<&'a HistoryFile>,
    children: BTreeMap<&'a str, HistoryTreeNode<'a>>,
}

impl<'a> HistoryTreeNode<'a> {
    fn insert(&mut self, file: &'a HistoryFile) {
        let mut node = self;
        for component in file.path.components() {
            node = node.children.entry(component).or_default();
        }
        node.files.push(file);
    }

    fn append_rows(
        &self,
        sha: Oid,
        collapsed: &HashSet<(Oid, String)>,
        rows: &mut Vec<HistoryRow>,
    ) {
        self.append_files(sha, 1, rows);
        self.append_children(sha, "", 1, collapsed, rows);
    }

    fn append_children(
        &self,
        sha: Oid,
        parent: &str,
        depth: usize,
        collapsed: &HashSet<(Oid, String)>,
        rows: &mut Vec<HistoryRow>,
    ) {
        for (&component, mut node) in &self.children {
            // A commit can replace a file with a directory at the same path.
            node.append_files(sha, depth, rows);
            if node.children.is_empty() {
                continue;
            }

            let mut name = component.to_string();
            while node.children.len() == 1 {
                let Some((&component, child)) = node.children.first_key_value() else {
                    break;
                };
                if !child.files.is_empty() || child.children.is_empty() {
                    break;
                }
                name.push('/');
                name.push_str(component);
                node = child;
            }

            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            };
            let key = (sha, path);
            let is_collapsed = collapsed.contains(&key);
            rows.push(HistoryRow::Directory {
                sha,
                path: key.1.clone(),
                name,
                depth,
                collapsed: is_collapsed,
            });
            if !is_collapsed {
                node.append_children(sha, &key.1, depth + 1, collapsed, rows);
            }
        }
    }

    fn append_files(&self, sha: Oid, depth: usize, rows: &mut Vec<HistoryRow>) {
        rows.extend(self.files.iter().map(|&file| HistoryRow::File {
            sha,
            file: file.clone(),
            depth,
        }));
    }
}

pub(super) fn history_rows(
    commits: &[CommitHistoryEntry],
    expanded: &HashMap<Oid, HistoryFileState>,
    collapsed: &HashSet<(Oid, String)>,
    tree: bool,
) -> Vec<HistoryRow> {
    let mut rows = Vec::new();
    for (index, commit) in commits.iter().enumerate() {
        rows.push(HistoryRow::Commit {
            index,
            sha: commit.sha,
        });
        match expanded.get(&commit.sha) {
            None => {}
            Some(HistoryFileState::Loading(_)) => rows.push(HistoryRow::Message {
                sha: commit.sha,
                text: "Loading files…".into(),
            }),
            Some(HistoryFileState::Error(error)) => rows.push(HistoryRow::Message {
                sha: commit.sha,
                text: format!("Failed to load files: {error}"),
            }),
            Some(HistoryFileState::Loaded { files, shallow }) => {
                if *shallow {
                    rows.push(HistoryRow::Message {
                        sha: commit.sha,
                        text: "Diff is limited by shallow history".into(),
                    });
                }
                if files.is_empty() && !shallow {
                    rows.push(HistoryRow::Message {
                        sha: commit.sha,
                        text: "No changed files".into(),
                    });
                }
                if tree {
                    let mut root = HistoryTreeNode::default();
                    for file in files {
                        root.insert(file);
                    }
                    root.append_rows(commit.sha, collapsed, &mut rows);
                } else {
                    let mut files = files.iter().collect::<Vec<_>>();
                    files.sort_by(|left, right| left.path.cmp(&right.path));
                    rows.extend(files.into_iter().map(|file| HistoryRow::File {
                        sha: commit.sha,
                        file: file.clone(),
                        depth: 1,
                    }));
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(sha: Oid) -> CommitHistoryEntry {
        CommitHistoryEntry {
            sha,
            tag_names: Vec::new(),
        }
    }

    fn expanded_modified_files(sha: Oid, paths: &[&str]) -> HashMap<Oid, HistoryFileState> {
        HashMap::from_iter([(
            sha,
            HistoryFileState::Loaded {
                files: paths
                    .iter()
                    .map(|&path| HistoryFile {
                        path: RepoPath::new(path).unwrap(),
                        status: CommitFileStatus::Modified,
                    })
                    .collect(),
                shallow: false,
            },
        )])
    }

    #[test]
    fn commit_layout_identity_ignores_position() {
        let sha = Oid::from_bytes(&[1; 20]).unwrap();
        let other_sha = Oid::from_bytes(&[2; 20]).unwrap();
        let row = HistoryRow::Commit { index: 0, sha };
        assert!(row.same_layout_row(&HistoryRow::Commit { index: 1, sha }));
        assert!(!row.same_layout_row(&HistoryRow::Commit {
            index: 0,
            sha: other_sha,
        }));
    }

    #[test]
    fn expanded_files_are_flattened_and_collapsed_by_directory() {
        let sha: Oid = "1234567890123456789012345678901234567890".parse().unwrap();
        let commits = [entry(sha)];
        let mut expanded = expanded_modified_files(sha, &["src/a.rs", "src/nested/b.rs", "top.rs"]);
        let mut collapsed = HashSet::default();
        assert_eq!(
            history_rows(&commits, &expanded, &collapsed, false).len(),
            4
        );
        assert_eq!(history_rows(&commits, &expanded, &collapsed, true).len(), 6);
        collapsed.insert((sha, "src".to_string()));
        let rows = history_rows(&commits, &expanded, &collapsed, true);
        assert_eq!(rows.len(), 3);
        assert!(
            matches!(&rows[1], HistoryRow::Directory { path, collapsed: true, .. } if path == "src")
        );
        assert!(
            matches!(&rows[2], HistoryRow::File { file, .. } if file.path.as_unix_str() == "top.rs")
        );
        expanded.remove(&sha);
        assert_eq!(history_rows(&commits, &expanded, &collapsed, true).len(), 1);
    }

    #[test]
    fn compact_directories_use_relative_labels_and_full_collapse_paths() {
        let sha: Oid = "1234567890123456789012345678901234567890".parse().unwrap();
        let commits = [entry(sha)];
        let expanded = expanded_modified_files(
            sha,
            &[
                "packages-other.rs",
                "packages/web/src/utils/file.rs",
                "packages/web/src/utils/deeper/nested.rs",
                "packages/web/src/components/button/index.rs",
            ],
        );
        let mut collapsed = HashSet::default();
        let rows = history_rows(&commits, &expanded, &collapsed, true);
        let directories = rows
            .iter()
            .filter_map(|row| match row {
                HistoryRow::Directory {
                    path, name, depth, ..
                } => Some((path.as_str(), name.as_str(), *depth)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            directories,
            [
                ("packages/web/src", "packages/web/src", 1),
                ("packages/web/src/components/button", "components/button", 2),
                ("packages/web/src/utils", "utils", 2),
                ("packages/web/src/utils/deeper", "deeper", 3),
            ]
        );
        assert!(matches!(
            rows.get(3),
            Some(HistoryRow::File { file, depth: 3, .. })
                if file.path.as_unix_str() == "packages/web/src/components/button/index.rs"
        ));

        collapsed.insert((sha, "packages/web/src".to_string()));
        let rows = history_rows(&commits, &expanded, &collapsed, true);
        assert!(matches!(
            rows.as_slice(),
            [
                HistoryRow::Commit { .. },
                HistoryRow::Directory {
                    path,
                    name,
                    depth: 1,
                    collapsed: true,
                    ..
                },
                HistoryRow::File { file, depth: 1, .. }
            ] if path == "packages/web/src" && name == path
                && file.path.as_unix_str() == "packages-other.rs"
        ));
    }

    #[test]
    fn loading_errors_and_shallow_boundaries_are_visible() {
        let sha: Oid = "1234567890123456789012345678901234567890".parse().unwrap();
        let commits = [entry(sha)];
        let mut expanded = HashMap::default();
        for state in [
            HistoryFileState::Loading(1),
            HistoryFileState::Error("failure".into()),
            HistoryFileState::Loaded {
                files: Vec::new(),
                shallow: true,
            },
        ] {
            expanded.insert(sha, state);
            let rows = history_rows(&commits, &expanded, &HashSet::default(), true);
            assert!(matches!(
                rows.as_slice(),
                [
                    HistoryRow::Commit { index: 0, .. },
                    HistoryRow::Message { .. }
                ]
            ));
        }
    }

    #[test]
    fn selection_tracks_commit_and_file_across_row_changes() {
        let first: Oid = "1234567890123456789012345678901234567890".parse().unwrap();
        let second: Oid = "2345678901234567890123456789012345678901".parse().unwrap();
        let mut expanded = HashMap::default();
        expanded.insert(first, HistoryFileState::Loading(1));
        expanded.insert(second, HistoryFileState::Loading(2));
        let rows = history_rows(
            &[entry(first), entry(second)],
            &expanded,
            &HashSet::default(),
            false,
        );
        assert_eq!(
            selected_row_index(&rows, &HistorySelection::Message(second)),
            Some(3)
        );
        let path = RepoPath::new("src/file.rs").unwrap();
        expanded.insert(
            second,
            HistoryFileState::Loaded {
                files: vec![HistoryFile {
                    path: path.clone(),
                    status: CommitFileStatus::Added,
                }],
                shallow: false,
            },
        );
        let rows = history_rows(
            &[entry(second), entry(first)],
            &expanded,
            &HashSet::default(),
            true,
        );
        assert_eq!(
            selected_row_index(&rows, &HistorySelection::File(second, path.clone())),
            Some(2)
        );
        assert_eq!(
            selected_row_index(&rows, &HistorySelection::Message(second)),
            Some(0)
        );
        let mut collapsed = HashSet::default();
        collapsed.insert((second, "src".to_string()));
        let rows = history_rows(&[entry(second), entry(first)], &expanded, &collapsed, true);
        assert_eq!(
            selected_row_index(&rows, &HistorySelection::File(second, path)),
            Some(0)
        );
    }
}
