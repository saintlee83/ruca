//! Workspace files dropped on a page. WebKit takes them as it takes a file from Finder, through
//! the public drag methods of its view, so the page finds them in a file input or a drop zone
//! and WebKit itself decides what the page may read.
//!
//! A page is given copies in a temporary folder of their own. A text field takes a dropped
//! file's path as text, and that must not tell a page where the workspace is.
use super::{Page, egui};
use crate::job::Job;
use block2::Block;
use cap_std::fs::Dir;
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, ProtocolObject},
};
use objc2_app_kit::{
    NSDragOperation, NSDraggingDestination, NSDraggingFormation, NSDraggingInfo, NSImage,
    NSPasteboard, NSSpringLoadingHighlight, NSView, NSWindow,
};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSPoint, NSString, NSURL};
use std::{
    cell::Cell,
    fs, io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
    },
};
use tempfile::TempDir;
use wry::WebViewExtMacOS;

struct Info {
    window: Retained<NSWindow>,
    board: Retained<NSPasteboard>,
    at: Cell<NSPoint>,
    count: isize,
    turn: isize,
}

define_class!(
    // SAFETY: NSObject has no additional subclass requirements, and every method the protocol
    // requires is here with its own types. Only the main thread's drag calls use it.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Info]
    struct RucaFileDrag;

    unsafe impl NSObjectProtocol for RucaFileDrag {}

    unsafe impl NSDraggingInfo for RucaFileDrag {
        #[unsafe(method_id(draggingDestinationWindow))]
        fn window(&self) -> Option<Retained<NSWindow>> {
            Some(self.ivars().window.clone())
        }

        #[unsafe(method(draggingSourceOperationMask))]
        fn allowed(&self) -> NSDragOperation {
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingLocation))]
        fn at(&self) -> NSPoint {
            self.ivars().at.get()
        }

        #[unsafe(method(draggedImageLocation))]
        fn image_at(&self) -> NSPoint {
            self.ivars().at.get()
        }

        #[unsafe(method_id(draggedImage))]
        fn image(&self) -> Option<Retained<NSImage>> {
            None
        }

        #[unsafe(method_id(draggingPasteboard))]
        fn board(&self) -> Retained<NSPasteboard> {
            self.ivars().board.clone()
        }

        #[unsafe(method_id(draggingSource))]
        fn source(&self) -> Option<Retained<AnyObject>> {
            None
        }

        #[unsafe(method(draggingSequenceNumber))]
        fn turn(&self) -> isize {
            self.ivars().turn
        }

        #[unsafe(method(slideDraggedImageTo:))]
        fn slide(&self, _to: NSPoint) {}

        #[unsafe(method_id(namesOfPromisedFilesDroppedAtDestination:))]
        fn promised(&self, _to: &NSURL) -> Option<Retained<NSArray<NSString>>> {
            None
        }

        #[unsafe(method(draggingFormation))]
        fn formation(&self) -> NSDraggingFormation {
            NSDraggingFormation::Default
        }

        #[unsafe(method(setDraggingFormation:))]
        fn set_formation(&self, _formation: NSDraggingFormation) {}

        #[unsafe(method(animatesToDestination))]
        fn animates(&self) -> bool {
            false
        }

        #[unsafe(method(setAnimatesToDestination:))]
        fn set_animates(&self, _on: bool) {}

        #[unsafe(method(numberOfValidItemsForDrop))]
        fn valid(&self) -> isize {
            self.ivars().count
        }

        #[unsafe(method(setNumberOfValidItemsForDrop:))]
        fn set_valid(&self, _count: isize) {}

        #[unsafe(method(enumerateDraggingItemsWithOptions:forView:classes:searchOptions:usingBlock:))]
        fn items(
            &self,
            _options: usize,
            _view: Option<&NSView>,
            _classes: &NSArray<AnyClass>,
            _search: &AnyObject,
            _each: &Block<dyn Fn(*mut AnyObject, isize, *mut Bool)>,
        ) {
        }

        #[unsafe(method(springLoadingHighlight))]
        fn highlight(&self) -> NSSpringLoadingHighlight {
            NSSpringLoadingHighlight::None
        }

        #[unsafe(method(resetSpringLoading))]
        fn reset(&self) {}
    }
);

/// One drag over one page. The copies it names are made only once it is dropped.
struct Drag {
    info: Retained<RucaFileDrag>,
    view: Retained<NSView>,
    folder: Arc<TempDir>,
    files: Vec<PathBuf>,
}

impl Drop for Drag {
    fn drop(&mut self) {
        // SAFETY: NSPasteboard's own method, on the board this drag made for itself.
        let _: () = unsafe { msg_send![&*self.info.ivars().board, releaseGlobally] };
    }
}

impl Drag {
    fn new(view: Retained<NSView>, files: Vec<PathBuf>, at: NSPoint) -> io::Result<Self> {
        static TURN: AtomicIsize = AtomicIsize::new(1);
        let window = view
            .window()
            .ok_or_else(|| io::Error::other("The page is not on screen."))?;
        let folder = Arc::new(tempfile::Builder::new().prefix("drop-").tempdir()?);
        let urls: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(at, file)| {
                let path = copy_at(&folder, at, file);
                let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                ProtocolObject::from_retained(url)
            })
            .collect();
        let board = NSPasteboard::pasteboardWithUniqueName();
        board.writeObjects(&NSArray::from_retained_slice(&urls));
        let info = RucaFileDrag::alloc(view.mtm()).set_ivars(Info {
            window,
            board,
            at: Cell::new(at),
            count: files.len() as isize,
            turn: TURN.fetch_add(1, Ordering::Relaxed),
        });
        // SAFETY: NSObject's initializer.
        let info: Retained<RucaFileDrag> = unsafe { msg_send![super(info), init] };
        view.draggingEntered(ProtocolObject::from_ref(&*info));
        Ok(Self {
            info,
            view,
            folder,
            files,
        })
    }

    fn moved(&self, at: NSPoint) {
        self.info.ivars().at.set(at);
        self.view
            .draggingUpdated(ProtocolObject::from_ref(&*self.info));
    }

    fn left(&self) {
        self.view
            .draggingExited(Some(ProtocolObject::from_ref(&*self.info)));
    }

    fn drop_here(&self) {
        let info = ProtocolObject::from_ref(&*self.info);
        self.view.draggingUpdated(info);
        if self.view.prepareForDragOperation(info) && self.view.performDragOperation(info) {
            self.view.concludeDragOperation(Some(info));
        }
    }
}

/// Files of one name from two folders keep their names, each in a folder of its own.
fn copy_at(folder: &TempDir, at: usize, file: &std::path::Path) -> PathBuf {
    let name = file.file_name().unwrap_or_default();
    folder.path().join(at.to_string()).join(name)
}

fn copy(root: &Dir, files: &[PathBuf], folder: &TempDir) -> io::Result<()> {
    for (at, file) in files.iter().enumerate() {
        let to = copy_at(folder, at, file);
        let mut from = crate::document::regular_file(root, file, false)?;
        fs::create_dir(folder.path().join(at.to_string()))?;
        io::copy(&mut from, &mut fs::File::create_new(to)?)?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Uploads {
    over: Option<Drag>,
    copying: Option<(Drag, Job<()>)>,
    /// What the page was given, which it may read for as long as it lives. WebKit reads the
    /// pasteboard only after the drop has returned.
    given: Vec<Drag>,
}

impl Uploads {
    /// A drop belongs to the page it was made on, not to the one that took its place.
    pub fn left_page(&mut self) {
        if let Some(drag) = self.over.take() {
            drag.left();
        }
        self.copying = None;
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(done) = self.copying.as_ref().and_then(|(_, job)| job.poll()) else {
            return;
        };
        let Some((drag, _)) = self.copying.take() else {
            return;
        };
        match done {
            Ok(()) => {
                drag.drop_here();
                self.given.push(drag);
            }
            Err(error) => {
                drag.left();
                crate::toast::info(ctx, format!("Could not drop the selection. {error}"));
            }
        }
    }
}

impl Page {
    /// Where the page can take a drop.
    pub(crate) fn shown(&self) -> Option<egui::Rect> {
        self.shown.filter(|_| self.view.is_some())
    }

    fn drag_point(&self, ctx: &egui::Context) -> Option<(Retained<NSView>, NSPoint)> {
        let web = self.view.as_ref()?.webview();
        let view: Retained<NSView> = web.into_super().into_super();
        let at = (ctx.pointer_latest_pos()? - self.shown?.min) * ctx.zoom_factor();
        let at = view.convertPoint_toView(NSPoint::new(at.x.into(), at.y.into()), None);
        Some((view, at))
    }

    /// Shows the page the `files` held over it, or takes them away again.
    pub(crate) fn drag_over(&mut self, ctx: &egui::Context, files: Option<Vec<PathBuf>>) {
        let point = files
            .filter(|files| !files.is_empty())
            .zip(self.drag_point(ctx));
        let Some((files, (view, at))) = point else {
            if let Some(drag) = self.uploads.over.take() {
                drag.left();
            }
            return;
        };
        match &self.uploads.over {
            Some(drag) if drag.files == files => drag.moved(at),
            _ => self.uploads.over = Drag::new(view, files, at).ok(),
        }
    }

    /// Gives the page copies of `files`, which lie in `root`.
    pub(crate) fn drop_files(
        &mut self,
        ctx: &egui::Context,
        root: Dir,
        files: Vec<PathBuf>,
    ) -> io::Result<()> {
        if self.uploads.copying.is_some() {
            return Err(io::Error::other(
                "Files are still being given to this page. Try again in a moment.",
            ));
        }
        let (view, at) = self
            .drag_point(ctx)
            .ok_or_else(|| io::Error::other("The page is not on screen."))?;
        let drag = match self.uploads.over.take() {
            Some(drag) if drag.files == files => {
                drag.moved(at);
                drag
            }
            _ => Drag::new(view, files.clone(), at)?,
        };
        let folder = drag.folder.clone();
        let job = Job::start(ctx, move || copy(&root, &files, &folder));
        self.uploads.copying = Some((drag, job));
        Ok(())
    }
}

#[test]
fn a_page_gets_copies_that_keep_their_names_and_follow_no_link() {
    let (root, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::create_dir(root.path().join("sub")).unwrap();
    fs::write(root.path().join("a.txt"), "one").unwrap();
    fs::write(root.path().join("sub/a.txt"), "two").unwrap();
    std::os::unix::fs::symlink("a.txt", root.path().join("link.txt")).unwrap();
    let dir = Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let files = ["a.txt", "sub/a.txt"].map(PathBuf::from);
    copy(&dir, &files, &folder).unwrap();
    for (at, words) in ["one", "two"].iter().enumerate() {
        let made = copy_at(&folder, at, &files[at]);
        assert!(made.ends_with("a.txt") && made.starts_with(folder.path()));
        assert_eq!(fs::read_to_string(made).unwrap(), *words);
    }
    let empty = tempfile::tempdir().unwrap();
    assert!(copy(&dir, &["link.txt".into()], &empty).is_err());
}
