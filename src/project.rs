//! Which folder to watch, and where swarmd keeps its own files.
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The git project that `dir` is in. Outside of one swarmd stays off: git is the way back if a merge goes wrong.
pub fn root(dir: &Path) -> io::Result<PathBuf> {
    let dir = dir.canonicalize().map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))?;
    dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("{} is not in a git project, so swarmd stays off. Run `git init` there first.", dir.display())))
}

/// `.git/swarmd`: git never lists, commits or cleans it.
pub fn state(root: &Path) -> io::Result<PathBuf> {
    let git = root.join(".git");
    // In a worktree or submodule `.git` is a file that says where the real one is.
    let git = if git.is_file() {
        let text = fs::read_to_string(&git)?;
        let to = text.strip_prefix("gitdir:").ok_or_else(|| io::Error::new(ErrorKind::InvalidData, format!("cannot read {}", git.display())))?;
        root.join(to.trim())
    } else { git };
    let git = git.canonicalize().map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", git.display())))?;
    // Merged files are swapped into place, which only works within one filesystem.
    if git.metadata()?.dev() != root.metadata()?.dev() {
        return Err(io::Error::new(ErrorKind::CrossesDevices, format!("{} is on another filesystem than the project, so swarmd stays off.", git.display())));
    }
    Ok(git.join("swarmd"))
}

#[test]
fn only_in_git_projects() {
    let top = std::env::temp_dir().canonicalize().unwrap().join(format!("swarmd-project-{}", std::process::id()));
    let (main, tree, bare) = (top.join("main"), top.join("tree"), top.join("bare"));
    for d in [main.join(".git/worktrees/tree"), main.join("src/deep"), tree.clone(), bare.clone()] { fs::create_dir_all(d).unwrap() }
    fs::write(tree.join(".git"), format!("gitdir: {}\n", main.join(".git/worktrees/tree").display())).unwrap();
    assert_eq!(root(&main.join("src/deep")).unwrap(), main);
    assert_eq!(state(&main).unwrap(), main.join(".git/swarmd"));
    assert_eq!(root(&tree).unwrap(), tree);
    assert_eq!(state(&tree).unwrap(), main.join(".git/worktrees/tree/swarmd"));
    assert!(root(&bare).unwrap_err().to_string().contains("stays off"));
    fs::write(tree.join(".git"), "gitdir: ../gone\n").unwrap();
    assert!(state(&tree).is_err());
    fs::remove_dir_all(top).unwrap();
}
