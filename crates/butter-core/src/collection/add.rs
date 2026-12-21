//! Adding imported requests and folders to a collection.

use std::fs;
use std::path::{Path, PathBuf};

use super::edit::{Kind, check_name, next_seq};
use super::request_file::RequestFile;
use super::{Collection, EditError, Format, SettingsFile};
use crate::bru::{Block, Document};
use crate::butter;
use crate::import::Item;
use crate::model::{Auth, Defaults, Request};

impl Collection {
    /// Writes `items` at the end of the folder `dir` (relative to the
    /// collection root; empty for the top level), in the collection's
    /// format, and returns the paths of the top-level items made.
    ///
    /// Names that are taken get `-2`, `-3`… in their file names, as new
    /// items always do. If a file can't be written, what was already made
    /// is removed again, so a failed import leaves nothing behind.
    ///
    /// # Errors
    ///
    /// Returns an error when `dir` isn't a folder of the collection or a
    /// file can't be written.
    pub fn add_items(&self, dir: &Path, items: &[Item]) -> Result<Vec<PathBuf>, EditError> {
        let requests = self.siblings(dir, Kind::Request)?;
        let folders = self.siblings(dir, Kind::Folder)?;
        let mut made = Vec::new();
        let result = self.add_into(
            dir,
            items,
            next_seq(&requests),
            next_seq(&folders),
            &mut made,
        );
        if let Err(err) = result {
            for path in made.iter().rev() {
                let full = self.root.join(path);
                if full.is_dir() {
                    let _ = fs::remove_dir_all(&full);
                } else {
                    let _ = fs::remove_file(&full);
                }
            }
            return Err(err);
        }
        Ok(made)
    }

    fn add_into(
        &self,
        dir: &Path,
        items: &[Item],
        mut request_seq: Option<u32>,
        mut folder_seq: Option<u32>,
        made: &mut Vec<PathBuf>,
    ) -> Result<(), EditError> {
        for item in items {
            let name = check_name(item.name()).unwrap_or(match item {
                Item::Request(_) => "Untitled request",
                Item::Folder { .. } => "Untitled folder",
            });
            match item {
                Item::Request(request) => {
                    let path = self.free_path(dir, name, Kind::Request, None);
                    let mut request = (**request).clone();
                    name.clone_into(&mut request.name);
                    request.seq = request_seq;
                    let text = self.request_text(&path, &request)?;
                    self.write_new(&path, &text)?;
                    made.push(path);
                    request_seq = request_seq.map(|s| s.saturating_add(1));
                }
                Item::Folder {
                    defaults, items, ..
                } => {
                    let path = self.free_path(dir, name, Kind::Folder, None);
                    let full = self.root.join(&path);
                    fs::create_dir(&full).map_err(|source| EditError::Io {
                        path: full.clone(),
                        source,
                    })?;
                    made.push(path.clone());
                    let settings = path.join(self.format.folder_file());
                    let text = self.new_folder_file(name, folder_seq);
                    self.write_new(&settings, &text)?;
                    let inherit = Defaults {
                        auth: Auth::Inherit,
                        ..Defaults::default()
                    };
                    if **defaults != inherit {
                        let mut file =
                            SettingsFile::written(self.root.join(&settings), &path, &text)?;
                        file.set_defaults(defaults);
                        file.save()?;
                    }
                    folder_seq = folder_seq.map(|s| s.saturating_add(1));
                    // What is made inside goes if the folder is removed.
                    self.add_into(&path, items, Some(1), Some(1), &mut Vec::new())?;
                }
            }
        }
        Ok(())
    }

    /// A new request file's text, in the collection's format.
    fn request_text(&self, path: &Path, request: &Request) -> Result<String, EditError> {
        Ok(match self.format {
            Format::Butter => butter::write::request(request),
            Format::Bru => {
                // Starts from the file a new request gets, then makes it
                // hold the request, so it is laid out as any other.
                let mut doc = Document::new();
                let mut meta = Block::dict("meta");
                if let Some(dict) = meta.as_dict_mut() {
                    dict.set("name", &request.name);
                    dict.set("type", "http");
                    if let Some(seq) = request.seq {
                        dict.set("seq", &seq.to_string());
                    }
                }
                doc.push_block(meta);
                let mut get = Block::dict("get");
                if let Some(dict) = get.as_dict_mut() {
                    dict.set("url", "");
                    dict.set("body", "none");
                    dict.set("auth", "inherit");
                }
                doc.push_block(get);
                let mut file = RequestFile::unsaved(self.root.join(path), &doc.to_string())?;
                file.set_request(request);
                file.doc.to_string()
            }
        })
    }
}
