use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::project::{DEFAULT_CONSOLE, Selection};

pub(crate) struct Endpoint {
    directory: PathBuf,
}

impl Endpoint {
    pub(crate) fn for_selection(selection: &Selection) -> io::Result<Self> {
        let user = fs::metadata("/proc/self")?.uid();
        let root = selection.root.as_os_str().as_encoded_bytes();
        let digest = if selection.console == DEFAULT_CONSOLE {
            blake3::hash(root)
        } else {
            let mut hash = blake3::Hasher::new();
            // Filesystem paths cannot contain NUL, so this domain differs from legacy inputs.
            hash.update(b"\0symgraph-selection");
            let mut field = |bytes: &[u8]| {
                hash.update(&(bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
            };
            field(root);
            field(symgraph_console::ENVIRONMENT.as_bytes());
            for argument in &selection.console {
                field(argument.as_bytes());
            }
            hash.finalize()
        }
        .to_hex();
        let directory = Path::new("/tmp").join(format!("symgraph-{user}-{}", &digest[..40]));
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let info = fs::symlink_metadata(&directory)?;
        if !info.is_dir() || info.uid() != user || info.mode() & 0o777 != 0o700 {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok(Self { directory })
    }

    pub(crate) fn socket(&self) -> PathBuf {
        self.directory.join("daemon.sock")
    }

    pub(crate) fn file(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.directory.join(name))
    }

    pub(crate) fn launch_ticket(&self) -> io::Result<String> {
        fs::read_to_string(self.directory.join("launch"))
    }

    pub(crate) fn authorize_launch(&self, ticket: &str) -> io::Result<()> {
        fs::write(self.directory.join("launch"), ticket)
    }

    pub(crate) fn clear_socket(&self) -> io::Result<()> {
        match fs::remove_file(self.socket()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

pub(crate) fn verify_executable(installed: Option<&Path>) -> io::Result<()> {
    let installed = installed.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let installed = fs::metadata(installed)?;
    let running = fs::metadata("/proc/self/exe")?;
    if (installed.dev(), installed.ino()) == (running.dev(), running.ino()) {
        Ok(())
    } else {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }
}
