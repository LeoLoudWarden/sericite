use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::Handle;
use crate::job::Progress;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathRelation {
    Missing,
    File(usize),
    Directory,
    ParentFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scan {
    Files {
        index: usize,
        comparison: usize,
    },
    Directories {
        batch: usize,
        entry: usize,
        comparison: usize,
    },
    Done,
}

#[derive(Debug, Default)]
pub(crate) struct PathClassifier {
    scan: Option<Scan>,
}

impl PathClassifier {
    pub(crate) fn step(
        &mut self,
        path: &[u8],
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<PathRelation>, Error> {
        match self.scan.unwrap_or(Scan::Files {
            index: 0,
            comparison: 0,
        }) {
            Scan::Files { index, comparison } => {
                let candidate = meter.workspace(workspace)?.files.get(index).map(|file| {
                    let length = path.len().min(file.path.len());
                    let byte =
                        (comparison < length).then(|| (file.path[comparison], path[comparison]));
                    (file.path.len(), byte)
                });
                let Some((file_path_len, byte)) = candidate else {
                    self.scan = Some(Scan::Directories {
                        batch: 0,
                        entry: 0,
                        comparison: 0,
                    });
                    return Ok(Progress::Continue);
                };
                if let Some((file_byte, path_byte)) = byte {
                    meter.work(1)?;
                    self.scan = Some(if file_byte == path_byte {
                        Scan::Files {
                            index,
                            comparison: comparison + 1,
                        }
                    } else {
                        Scan::Files {
                            index: index + 1,
                            comparison: 0,
                        }
                    });
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                if path.len() == file_path_len {
                    return Ok(Progress::Done(PathRelation::File(index)));
                }
                if path.len() < file_path_len {
                    let workspace = meter.workspace(workspace)?;
                    if workspace.files[index].path[path.len()] == b'/' {
                        return Ok(Progress::Done(PathRelation::Directory));
                    }
                }
                if file_path_len < path.len() && path[file_path_len] == b'/' {
                    return Ok(Progress::Done(PathRelation::ParentFile));
                }
                self.scan = Some(Scan::Files {
                    index: index + 1,
                    comparison: 0,
                });
                Ok(Progress::Continue)
            }
            Scan::Directories {
                batch,
                entry,
                comparison,
            } => {
                let candidate = meter
                    .workspace(workspace)?
                    .directory_batches
                    .get(batch)
                    .and_then(|batch| batch.directories.get(entry))
                    .map(|directory| {
                        let length = path.len().min(directory.path.len());
                        let byte = (comparison < length)
                            .then(|| (directory.path[comparison], path[comparison]));
                        (directory.path.len(), byte)
                    });
                let Some((directory_path_len, byte)) = candidate else {
                    self.scan = Some(Scan::Done);
                    return Ok(Progress::Continue);
                };
                if let Some((directory_byte, path_byte)) = byte {
                    meter.work(1)?;
                    let next = if directory_byte == path_byte {
                        Scan::Directories {
                            batch,
                            entry,
                            comparison: comparison + 1,
                        }
                    } else {
                        let (batch, entry) = Self::next_directory(meter, workspace, batch, entry)?;
                        Scan::Directories {
                            batch,
                            entry,
                            comparison: 0,
                        }
                    };
                    self.scan = Some(next);
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                if path.len() == directory_path_len
                    || (path.len() < directory_path_len && {
                        let workspace = meter.workspace(workspace)?;
                        workspace.directory_batches[batch].directories[entry].path[path.len()]
                            == b'/'
                    })
                {
                    return Ok(Progress::Done(PathRelation::Directory));
                }
                let (batch, entry) = Self::next_directory(meter, workspace, batch, entry)?;
                self.scan = Some(Scan::Directories {
                    batch,
                    entry,
                    comparison: 0,
                });
                Ok(Progress::Continue)
            }
            Scan::Done => Ok(Progress::Done(PathRelation::Missing)),
        }
    }

    fn next_directory(
        meter: &Meter<'_>,
        workspace: Handle,
        batch: usize,
        entry: usize,
    ) -> Result<(usize, usize), Error> {
        let workspace = meter.workspace(workspace)?;
        if entry + 1 < workspace.directory_batches[batch].directories.len() {
            Ok((batch, entry + 1))
        } else {
            Ok((batch + 1, 0))
        }
    }
}
