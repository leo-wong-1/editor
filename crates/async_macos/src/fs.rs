//! Async wrappers over `std::fs` that run on GCD worker threads.

use std::fs;
use std::io;
use std::path::Path;
use std::path::PathBuf;

use crate::gcd::unblock;

macro_rules! wrap {
    ($(#[$meta:meta])* $name:ident($($arg:ident),+) -> $ret:ty = $call:expr) => {
        $(#[$meta])*
        pub async fn $name($($arg: impl AsRef<Path>),+) -> io::Result<$ret> {
            $(let $arg = $arg.as_ref().to_owned();)+
            unblock(move || $call).await
        }
    };
}

wrap!(metadata(path) -> fs::Metadata = fs::metadata(path));
wrap!(symlink_metadata(path) -> fs::Metadata = fs::symlink_metadata(path));
wrap!(read_link(path) -> PathBuf = fs::read_link(path));
wrap!(read_to_string(path) -> String = fs::read_to_string(path));
wrap!(create_dir_all(path) -> () = fs::create_dir_all(path));
wrap!(remove_dir(path) -> () = fs::remove_dir(path));
wrap!(remove_dir_all(path) -> () = fs::remove_dir_all(path));
wrap!(remove_file(path) -> () = fs::remove_file(path));
wrap!(copy(from, to) -> u64 = fs::copy(from, to));
wrap!(rename(from, to) -> () = fs::rename(from, to));

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use futures::executor::block_on;

    use super::*;

    #[test]
    fn round_trips_files_and_dirs() {
        block_on(async {
            let root = std::env::temp_dir().join(format!("util-async-fs-{}", std::process::id()));
            remove_dir_all(&root).await.ok();
            let nested = root.join("a/b");
            create_dir_all(&nested).await.unwrap();
            assert!(metadata(&nested).await.unwrap().is_dir());

            let file = nested.join("file.txt");
            fs::write(&file, "hello").unwrap();
            assert_eq!(read_to_string(&file).await.unwrap(), "hello");

            let copied = nested.join("copy.txt");
            assert_eq!(copy(&file, &copied).await.unwrap(), 5);
            let renamed = nested.join("renamed.txt");
            rename(&copied, &renamed).await.unwrap();
            metadata(&copied).await.unwrap_err();

            let link = nested.join("link");
            symlink(&file, &link).unwrap();
            assert!(symlink_metadata(&link).await.unwrap().is_symlink());
            assert_eq!(read_link(&link).await.unwrap(), file);

            remove_file(&renamed).await.unwrap();
            remove_dir(&nested).await.unwrap_err();
            remove_dir_all(&root).await.unwrap();
            metadata(&root).await.unwrap_err();
        });
    }
}
