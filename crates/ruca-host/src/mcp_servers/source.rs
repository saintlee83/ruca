//! Only the two literal source locations below can ever be opened. Bind
//! every directory, the file itself and the reviewed bytes before serving.
use super::{DENIED, Fault, Inventory, LIMIT, Options, Store};
use crate::{files, worktree_ps::Grant};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use ring::digest::{SHA256, digest};
use ruca_workspace::{ProjectKind, lineage::Checkout};
use same_file::Handle;
use std::{
    io::{self, Read},
    path::Path,
};
use zeroize::Zeroizing;

const FILE_LIMIT: usize = 256 * 1024;
const USER_DIRS: [&str; 2] = ["mcp-servers", ".orca"];
const USER_FILE: &str = "bot-tools.json";
const WORKSPACE_FILE: &str = ".mcp.json";

enum Root {
    Profile,
    Workspace(Box<Grant>, Option<Checkout>),
}

#[derive(PartialEq)]
struct Stamp {
    ids: Vec<Handle>,
    hash: Option<[u8; 32]>,
}
struct Readout {
    stamp: Stamp,
    raw: Option<Zeroizing<Vec<u8>>>,
}

pub(super) struct Pin {
    root: Root,
    approved: Stamp,
}

fn id(dir: &Dir) -> Result<Handle, Fault> {
    Handle::from_file(dir.try_clone().map_err(|_| DENIED)?.into_std_file()).map_err(|_| DENIED)
}
fn missing<T>(v: io::Result<T>) -> Result<Option<T>, Fault> {
    match v {
        Ok(item) => Ok(Some(item)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(DENIED),
    }
}
fn real_directory(path: &Path) -> Result<(), Fault> {
    let meta = path.symlink_metadata().map_err(|_| DENIED)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(DENIED);
        }
    }
    meta.is_dir().then_some(()).ok_or(DENIED)
}
fn direct(meta: &cap_std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

impl Root {
    fn directory(&self, store: &Store) -> Result<Dir, Fault> {
        match self {
            Self::Profile => {
                real_directory(store.profile_dir())?;
                let root =
                    ruca_workspace::canonical_path(store.profile_dir()).map_err(|_| DENIED)?;
                let file = root.join(USER_DIRS[0]).join(USER_DIRS[1]).join(USER_FILE);
                if store
                    .list()
                    .map_err(|_| DENIED)?
                    .iter()
                    .any(|project| file.starts_with(&project.path))
                {
                    return Err(DENIED);
                }
                Dir::open_ambient_dir(root, cap_std::ambient_authority()).map_err(|_| DENIED)
            }
            Self::Workspace(grant, checkout) => {
                real_directory(&grant.share.supplied_path)?;
                grant.active(store)?;
                if let Some(pin) = checkout
                    && Checkout::read(&grant.project.path, &grant.share.path)
                        .as_ref()
                        .ok()
                        != Some(pin)
                {
                    return Err(DENIED);
                }
                grant.share.root.try_clone().map_err(|_| DENIED)
            }
        }
    }
    fn read(&self, store: &Store) -> Result<Readout, Fault> {
        let mut dir = self.directory(store)?;
        let mut data = Readout {
            stamp: Stamp {
                ids: vec![id(&dir)?],
                hash: None,
            },
            raw: None,
        };
        let name = if matches!(self, Self::Profile) {
            for part in USER_DIRS {
                let Some(meta) = missing(dir.symlink_metadata(part))? else {
                    return Ok(data);
                };
                if !meta.is_dir() || !direct(&meta) {
                    return Err(DENIED);
                }
                dir = dir.open_dir_nofollow(part).map_err(|_| DENIED)?;
                if !direct(&dir.dir_metadata().map_err(|_| DENIED)?) {
                    return Err(DENIED);
                }
                files::check_child(&dir, &[], &[])?;
                data.stamp.ids.push(id(&dir)?);
            }
            USER_FILE
        } else {
            WORKSPACE_FILE
        };
        let Some(meta) = missing(dir.symlink_metadata(name))? else {
            return Ok(data);
        };
        if !direct(&meta) || !meta.is_file() {
            return Err(DENIED);
        }
        let file = files::single_regular(&dir, name, false)?;
        let meta = file.metadata().map_err(|_| DENIED)?;
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt;
            if meta.mode() & 0o400 == 0
                || meta.uid() != dir.dir_metadata().map_err(|_| DENIED)?.uid()
            {
                return Err(DENIED);
            }
        }
        if meta.len() > FILE_LIMIT as u64 {
            return Err(LIMIT);
        }
        let mut bytes = Zeroizing::new(Vec::new());
        (&file)
            .take(FILE_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| DENIED)?;
        if bytes.len() as u64 != meta.len() {
            return Err(DENIED);
        }
        data.stamp
            .ids
            .push(Handle::from_file(file.into_std()).map_err(|_| DENIED)?);
        data.stamp.hash = Some(
            digest(&SHA256, &bytes)
                .as_ref()
                .try_into()
                .map_err(|_| DENIED)?,
        );
        data.raw = Some(bytes);
        Ok(data)
    }
}
impl Pin {
    pub(super) fn hold(&self, store: &Store) -> Option<Result<std::fs::File, Fault>> {
        match &self.root {
            Root::Workspace(grant, _) => Some(grant.hold_registration(store).map_err(|_| DENIED)),
            Root::Profile => None,
        }
    }
    pub(super) fn verify(&self, store: &Store) -> Result<(), Fault> {
        if self.root.read(store)?.stamp != self.approved {
            return Err(DENIED);
        }
        Ok(())
    }
}
pub(super) fn capture(
    store: &Store,
    o: &Options,
    credentials: &[Option<&Path>],
    inventory: &mut Inventory,
) -> Result<Vec<Pin>, Fault> {
    let mut roots = Vec::new();
    if o.share_user_mcp_servers {
        let user = ruca_workspace::canonical_path(store.profile_dir())
            .map_err(|_| DENIED)?
            .join(USER_DIRS[0])
            .join(USER_DIRS[1])
            .join(USER_FILE);
        for path in credentials.iter().flatten() {
            let path = std::path::absolute(path).map_err(|_| DENIED)?;
            if path == user
                || ruca_workspace::canonical_path(&path).is_ok_and(|p| p == user)
                || path.file_name() == user.file_name()
                    && path
                        .parent()
                        .and_then(|p| ruca_workspace::canonical_path(p).ok())
                        .as_deref()
                        == user.parent()
            {
                return Err(DENIED);
            }
        }
        roots.push(Root::Profile);
    }
    let workspaces =
        Grant::capture(store, &o.share_mcp_servers, credentials, true).map_err(|_| DENIED)?;
    for grant in workspaces {
        let checkout = (grant.project.kind == ProjectKind::Git)
            .then(|| Checkout::read(&grant.project.path, &grant.share.path))
            .transpose()
            .map_err(|_| DENIED)?;
        roots.push(Root::Workspace(Box::new(grant), checkout));
    }
    let mut pins = Vec::new();
    for root in roots {
        let data = root.read(store)?;
        let user = matches!(root, Root::Profile);
        let pin = Pin {
            root,
            approved: data.stamp,
        };
        pin.verify(store)?;
        inventory.add(user, data.raw.as_ref().map(|b| b.as_slice()))?;
        pins.push(pin);
    }
    Ok(pins)
}
