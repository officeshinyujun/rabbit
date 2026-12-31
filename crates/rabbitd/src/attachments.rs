//! Images sent with messages: `<data dir>/attachments/<session>/<id>.<ext>`,
//! served and recorded in the timeline as `/attachments/<session>/<id>.<ext>`.
//!
//! Every part of a path is made here or checked to be hex, so a client cannot
//! name a file of its own choosing.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rabbit_protocol::{
    ErrorCode, ImageFormat, MAX_IMAGE_BYTES, MAX_IMAGES, ProtocolError, SessionId,
};

use crate::app::fail;

const PREFIX: &str = "/attachments/";
const FORMATS: [ImageFormat; 2] = [ImageFormat::Png, ImageFormat::Jpeg];

pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("attachments")
}

fn magic(format: ImageFormat) -> &'static [u8] {
    match format {
        ImageFormat::Png => b"\x89PNG\r\n\x1a\n",
        ImageFormat::Jpeg => b"\xff\xd8\xff",
    }
}

/// As the protocol has the client make it.
fn is_image_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Keep an image of an existing session. The same upload again is fine; an id
/// never changes what it names, as the timeline may already point at it.
pub fn save(
    data_dir: &Path,
    session: &SessionId,
    image_id: &str,
    format: ImageFormat,
    data: &[u8],
) -> Result<(), ProtocolError> {
    let bad = |message: &str| fail(ErrorCode::BadRequest, message);
    if !is_image_id(image_id) {
        return Err(bad("invalid image id"));
    }
    if data.len() > MAX_IMAGE_BYTES {
        return Err(bad("the image is too large"));
    }
    if !data.starts_with(magic(format)) {
        return Err(bad("the data is not an image of that format"));
    }
    let dir = root(data_dir).join(&session.0);
    for other in FORMATS {
        let file = dir.join(format!("{image_id}.{}", other.extension()));
        if file.exists() {
            let same = other == format && fs::read(&file).is_ok_and(|old| old == data);
            return if same {
                Ok(())
            } else {
                Err(bad("this image id is already used"))
            };
        }
    }
    let file = dir.join(format!("{image_id}.{}", format.extension()));
    write(&dir, &file, data).map_err(|e| {
        fail(
            ErrorCode::Internal,
            format!("could not keep the image: {e}"),
        )
    })
}

/// Renamed into place, so nobody sees half of it.
fn write(dir: &Path, file: &Path, data: &[u8]) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let temporary = file.with_extension("tmp");
    // Left by a daemon that died while writing.
    let _ = fs::remove_file(&temporary);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?
        .write_all(data)?;
    fs::rename(temporary, file)
}

/// The paths of the images a message names, all uploaded to this session.
pub fn resolve(
    data_dir: &Path,
    session: &SessionId,
    ids: &[String],
) -> Result<Vec<String>, ProtocolError> {
    if ids.len() > MAX_IMAGES {
        return Err(fail(
            ErrorCode::BadRequest,
            format!("at most {MAX_IMAGES} images a message"),
        ));
    }
    let dir = root(data_dir).join(&session.0);
    ids.iter()
        .map(|id| {
            FORMATS
                .iter()
                .filter(|_| is_image_id(id))
                .map(|format| format!("{id}.{}", format.extension()))
                .find(|name| dir.join(name).is_file())
                .map(|name| format!("{PREFIX}{}/{name}", session.0))
                .ok_or_else(|| {
                    fail(
                        ErrorCode::NotFound,
                        "an image was not uploaded to this session",
                    )
                })
        })
        .collect()
}

/// The file and media type a path names under [`root`], if it is one of ours.
pub fn file(root: &Path, path: &str) -> Option<(PathBuf, &'static str)> {
    let (session, name) = path.strip_prefix(PREFIX)?.split_once('/')?;
    let (id, extension) = name.split_once('.')?;
    let format = FORMATS.into_iter().find(|f| f.extension() == extension)?;
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    (hex(session) && hex(id)).then(|| (root.join(session).join(name), format.mime()))
}

/// Media type and bytes of each path, to hand to the harness.
pub fn load(data_dir: &Path, paths: &[String]) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    let root = root(data_dir);
    paths
        .iter()
        .map(|path| {
            let (file, mime) =
                file(&root, path).ok_or_else(|| "an attached image is invalid".to_owned())?;
            let data = fs::read(file).map_err(|e| format!("an attached image is gone: {e}"))?;
            Ok((mime, data))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_names_are_reachable() {
        let root = Path::new("/data/attachments");
        let (path, mime) = file(root, "/attachments/0a/1b.jpg").unwrap();
        assert_eq!((path, mime), (root.join("0a/1b.jpg"), "image/jpeg"));
        for no in [
            "/attachments/0a/1b.gif",
            "/attachments/0a/1b",
            "/attachments/0a/1b.png.tmp",
            "/attachments/0a/1b.tmp",
            "/attachments/../token",
            "/attachments/0a/../../token",
            "/attachments/0a/..png",
            "/attachments//1b.png",
            "/attachments/0a/x/1b.png",
            "/mockups/0a/1b.png",
        ] {
            assert!(file(root, no).is_none(), "{no}");
        }
    }
}
