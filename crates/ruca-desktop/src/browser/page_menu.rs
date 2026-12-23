//! Orca's menu for what was right-clicked in a page. WebKit still decides when one opens and
//! what lies under the pointer, so a page can neither open a menu nor name its target. All that
//! an item acts on is read before the menu shows, and leaves here only by the user's choice.
use super::{
    ENGINES, Url, address, commands,
    dialogs::{Asked, Kind},
    external::web_url,
    native::Sink,
    search_address,
};
use crate::browser::{Told, commands::Action};
use block2::{Block, RcBlock};
use objc2::{
    DefinedClass, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{NSMenu, NSMenuItem};
use objc2_foundation::{
    NSData, NSError, NSObject, NSObjectProtocol, NSString, NSURL, NSURLRequest, NSURLResponse,
};
use objc2_web_kit::{
    WKContentWorld, WKDownload, WKDownloadDelegate, WKFrameInfo, WKUIDelegate, WKWebView,
};
use std::{cell::RefCell, path::PathBuf, ptr::NonNull};
use wry::WebViewExtMacOS;

/// Characters of an image kept in its own address, and of a selection.
const IMAGE: usize = 2 << 20;
const SELECTION: usize = 1 << 20;

const COPY: &str = "WKMenuItemIdentifierCopy";
const COPY_IMAGE: &str = "WKMenuItemIdentifierCopyImage";
const INSPECT: &str = "WKMenuItemIdentifierInspectElement";

/// What an item does, with what it does it to.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Choice {
    Open { url: String, front: bool },
    External(String),
    Copy(String, &'static str),
    Save(String),
    Go(Action),
}

#[derive(Debug, PartialEq)]
enum Does {
    Ours(Choice),
    /// WebKit's own item, by its identifier.
    WebKit(&'static str),
    /// An editing command of the page's view.
    Edit(Sel),
    Undo,
    Redo,
}

struct Item {
    label: String,
    does: Does,
    enabled: bool,
}

/// What was right-clicked, as WebKit reported it.
#[derive(Clone, Default)]
struct Target {
    /// A page of the workspace's files, which has no way to the web and saves nothing.
    local: bool,
    page: String,
    link: Option<String>,
    image: Option<String>,
    /// WebKit has the image's pixels.
    pixels: bool,
    editable: bool,
    /// WebKit offers to copy a selection. Its text is missing when it is too long to take.
    selected: bool,
    selection: Option<String>,
    back: bool,
    forward: bool,
    inspect: bool,
}

/// An image the user may save by its address: one on the web, or one the address itself holds.
fn image_url(raw: &str) -> Option<Url> {
    web_url(raw).or_else(|| {
        (raw.len() <= IMAGE && raw.starts_with("data:image/"))
            .then(|| Url::parse(raw).ok())
            .flatten()
    })
}

/// Orca's sections: those of what was clicked, or the page's own when it was nothing special.
fn sections(target: &Target, engine: &str) -> Vec<Vec<Item>> {
    let item = |label: &str, does, enabled| Item {
        label: label.to_owned(),
        does,
        enabled,
    };
    let ours = |label: &str, choice| item(label, Does::Ours(choice), true);
    let open = |url: &Url, front| Choice::Open {
        url: url.to_string(),
        front,
    };
    let mut all = Vec::new();
    if target.editable {
        all.push(vec![
            item("Undo", Does::Undo, true),
            item("Redo", Does::Redo, true),
        ]);
        all.push(
            [
                ("Cut", sel!(cut:)),
                ("Copy", sel!(copy:)),
                ("Paste", sel!(paste:)),
                ("Paste and Match Style", sel!(pasteAsPlainText:)),
                ("Select All", sel!(selectAll:)),
            ]
            .map(|(label, command)| item(label, Does::Edit(command), true))
            .into(),
        );
    }
    if let Some(url) = target.link.as_deref().and_then(web_url) {
        let mut links = Vec::new();
        // What a local page has read must not leave in an address.
        if !target.local {
            links.push(ours("Open Link In Ruca Browser", open(&url, false)));
            links.push(ours(
                "Open Link In Default Browser",
                Choice::External(url.to_string()),
            ));
        }
        let copy = Choice::Copy(url.into(), "link address");
        links.push(ours("Copy Link Address", copy));
        all.push(links);
    }
    let mut images = Vec::new();
    let image = target.image.as_deref().filter(|_| !target.local);
    let image = image.and_then(image_url);
    if let Some(url) = &image {
        if web_url(url.as_str()).is_some() {
            images.push(ours("Open Image in New Tab", open(url, false)));
        }
        images.push(ours("Save Image", Choice::Save(url.to_string())));
    }
    if target.image.is_some() {
        images.push(item("Copy Image", Does::WebKit(COPY_IMAGE), target.pixels));
    }
    if let Some(url) = image {
        let copy = Choice::Copy(url.into(), "image address");
        images.push(ours("Copy Image Address", copy));
    }
    if !images.is_empty() {
        all.push(images);
    }
    let text = target.selection.as_deref().filter(|_| target.selected);
    let mut selection = Vec::new();
    // An editable field has its own Copy above.
    if target.selected && !target.editable {
        match text {
            Some(text) if text.trim().is_empty() => (),
            // A page can change what its own copy event puts on the clipboard.
            Some(text) => {
                selection.push(ours("Copy", Choice::Copy(text.to_owned(), "selection")));
            }
            None => selection.push(item("Copy", Does::WebKit(COPY), true)),
        }
    }
    if let Some(text) = text.map(str::trim).filter(|_| !target.local)
        && let Some(shown) = commands::clean_title(text)
        && let Ok(url) = address(search_address(text, engine).as_str())
    {
        let (_, name) = ENGINES
            .iter()
            .find(|e| e.0 == engine)
            .unwrap_or(&ENGINES[0]);
        let shown = if shown.chars().count() > 32 {
            shown.chars().take(31).chain(['…']).collect()
        } else {
            shown
        };
        let label = format!("Search {name} for “{shown}”");
        selection.push(ours(&label, open(&url, true)));
    }
    if !selection.is_empty() {
        all.push(selection);
    }
    if all.is_empty() {
        let go = |label, action, enabled| item(label, Does::Ours(Choice::Go(action)), enabled);
        all.push(vec![
            go("Back", Action::Back, target.back),
            go("Forward", Action::Forward, target.forward),
            go("Reload", Action::Reload, true),
        ]);
        if let Some(url) = web_url(&target.page).filter(|_| !target.local) {
            all.push(vec![
                ours(
                    "Open Page In Default Browser",
                    Choice::External(url.to_string()),
                ),
                ours("Copy Page URL", Choice::Copy(url.into(), "page URL")),
            ]);
        }
    }
    if target.inspect {
        all.push(vec![item("Inspect", Does::WebKit(INSPECT), true)]);
    }
    all
}

/// How many of WebKit's items are its spelling suggestions. They come first, in groups of their
/// own, and unlike the items after them carry no identifier. A group is what lies between two
/// separators, the `None`s.
fn spelling(items: &[Option<bool>]) -> usize {
    let mut kept = 0;
    let mut at = 0;
    for group in items.split(Option::is_none) {
        // The last group has no separator after it, and is never spelling.
        if at + group.len() == items.len() || group.contains(&Some(true)) {
            break;
        }
        if !group.is_empty() {
            kept = at + group.len();
        }
        at += group.len() + 1;
    }
    kept
}

type Starts = dyn FnMut(String, &mut PathBuf) -> bool;
type Ends = dyn Fn(String, Option<PathBuf>, bool);

pub(super) struct State {
    original: Retained<ProtocolObject<dyn WKUIDelegate>>,
    sink: Sink,
    local: bool,
    starts: RefCell<Box<Starts>>,
    ends: Box<Ends>,
}

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. WebKit
    // invokes this per-view delegate on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    pub(super) struct RucaBrowserMenus;

    unsafe impl NSObjectProtocol for RucaBrowserMenus {}

    impl RucaBrowserMenus {
        // wry goes on answering for new windows, file choosers and permissions.
        #[unsafe(method(respondsToSelector:))]
        fn responds(&self, selector: Sel) -> bool {
            let own: bool = unsafe { msg_send![super(self), respondsToSelector: selector] };
            own || self.ivars().original.respondsToSelector(selector)
        }

        #[unsafe(method_id(forwardingTargetForSelector:))]
        fn forward(&self, selector: Sel) -> Option<Retained<ProtocolObject<dyn WKUIDelegate>>> {
            let original = &self.ivars().original;
            original.respondsToSelector(selector).then(|| original.clone())
        }

        // WebKit's public settings have no page menu for macOS. A system that does not know
        // this method never calls it, and keeps its own menu.
        #[unsafe(method(_webView:getContextMenuFromProposedMenu:forElement:userInfo:completionHandler:))]
        fn opening(
            &self,
            view: &WKWebView,
            proposed: Option<&NSMenu>,
            element: Option<&AnyObject>,
            _info: Option<&AnyObject>,
            done: &Block<dyn Fn(*mut NSMenu)>,
        ) {
            self.open(view, proposed, element, done);
        }
    }

    unsafe impl WKUIDelegate for RucaBrowserMenus {
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            _view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &Block<dyn Fn()>,
        ) {
            let done = done.copy();
            self.ask(Kind::Alert, frame, message, None, move |_| done.call(()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            _view: &WKWebView,
            message: &NSString,
            frame: &WKFrameInfo,
            done: &Block<dyn Fn(Bool)>,
        ) {
            let done = done.copy();
            self.ask(Kind::Confirm, frame, message, None, move |answer| {
                done.call((Bool::new(answer.is_some()),));
            });
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            _view: &WKWebView,
            message: &NSString,
            text: Option<&NSString>,
            frame: &WKFrameInfo,
            done: &Block<dyn Fn(*mut NSString)>,
        ) {
            let done = done.copy();
            self.ask(Kind::Prompt, frame, message, text, move |answer| {
                let answer = answer.map(NSString::from_str);
                done.call((answer.as_deref().map_or(std::ptr::null_mut(), |text| {
                    std::ptr::from_ref(text).cast_mut()
                }),));
            });
        }
    }

    // An image the user saves is a download like any the page starts, under the same rules.
    unsafe impl WKDownloadDelegate for RucaBrowserMenus {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn placing(
            &self,
            download: &WKDownload,
            _response: &NSURLResponse,
            name: &NSString,
            done: &Block<dyn Fn(*mut NSURL)>,
        ) {
            let mut path = PathBuf::from(name.to_string());
            let started = requested(download)
                .is_some_and(|url| (self.ivars().starts.borrow_mut())(url, &mut path));
            let to = started.then(|| NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())));
            done.call((to.as_deref().map_or(std::ptr::null_mut(), |url| {
                std::ptr::from_ref(url).cast_mut()
            }),));
        }

        #[unsafe(method(downloadDidFinish:))]
        fn finished(&self, download: &WKDownload) {
            self.ended(download, true);
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn stopped(&self, download: &WKDownload, _error: &NSError, _resume: Option<&NSData>) {
            self.ended(download, false);
        }
    }
);

fn requested(download: &WKDownload) -> Option<String> {
    // SAFETY: A getter of the live download WebKit passed to its delegate.
    let request = unsafe { download.originalRequest() }?;
    Some(request.URL()?.absoluteString()?.to_string())
}

/// An address WebKit's hit test gives by `name`, unless it is absurdly long.
fn hit_url(hit: &AnyObject, name: Sel) -> Option<String> {
    let url = object(hit, name)?.downcast::<NSURL>().ok()?;
    url.absoluteString()
        .filter(|url| url.length() <= IMAGE)
        .map(|url| url.to_string())
}

/// The object a getter gives, if there is one by that name on this system.
fn object(of: &AnyObject, name: Sel) -> Option<Retained<AnyObject>> {
    // SAFETY: Only getters without arguments that return an object are named here.
    unsafe {
        let known: bool = msg_send![of, respondsToSelector: name];
        known
            .then(|| msg_send![of, performSelector: name])
            .flatten()
    }
}

fn identifier(item: &NSMenuItem) -> Option<String> {
    let name = object(item, sel!(identifier))?
        .downcast::<NSString>()
        .ok()?;
    Some(name.to_string())
}

fn find(menu: &NSMenu, name: &str) -> Option<Retained<NSMenuItem>> {
    let items = menu.itemArray();
    items
        .iter()
        .find(|item| identifier(item).as_deref() == Some(name))
}

fn usable(menu: &NSMenu, name: &str) -> bool {
    find(menu, name).is_some_and(|item| item.isEnabled())
}

impl RucaBrowserMenus {
    pub fn install(
        view: &wry::WebView,
        sink: Sink,
        local: bool,
        starts: impl FnMut(String, &mut PathBuf) -> bool + 'static,
        ends: impl Fn(String, Option<PathBuf>, bool) + 'static,
    ) -> Option<Retained<Self>> {
        let web = view.webview();
        // SAFETY: These are the original weak delegate and its replacement
        // for this exact WKWebView. Both have strong owners until teardown.
        unsafe {
            let this = Self::alloc(web.mtm()).set_ivars(State {
                original: web.UIDelegate()?,
                sink,
                local,
                starts: RefCell::new(Box::new(starts)),
                ends: Box::new(ends),
            });
            let this: Retained<Self> = msg_send![super(this), init];
            web.setUIDelegate(Some(ProtocolObject::from_ref(&*this)));
            Some(this)
        }
    }

    fn ask(
        &self,
        kind: Kind,
        frame: &WKFrameInfo,
        message: &NSString,
        text: Option<&NSString>,
        answer: impl FnOnce(Option<&str>) + 'static,
    ) {
        // SAFETY: Side-effect-free getters of the frame WebKit passed to its delegate. The
        // frame that asks is named, so an embedded page cannot speak as the site around it.
        let origin = unsafe {
            let origin = frame.securityOrigin();
            let (scheme, host) = (origin.protocol(), origin.host());
            match origin.port() {
                0 => format!("{scheme}://{host}"),
                port => format!("{scheme}://{host}:{port}"),
            }
        };
        let text = text.map(NSString::to_string).unwrap_or_default();
        let origin = address(&origin).ok();
        let asked = Asked::new(kind, origin.as_ref(), &message.to_string(), &text, answer);
        self.ivars().sink.tell(Told::Dialog(asked));
    }

    /// Saves the image at `url`, the address the menu showed, to Downloads.
    pub fn save(&self, view: &wry::WebView, url: &str) {
        let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
            return;
        };
        let web = view.webview();
        if self.ivars().local
            || !web.respondsToSelector(sel!(startDownloadUsingRequest:completionHandler:))
        {
            return;
        }
        let this = self.retain();
        let begun = RcBlock::new(move |download: NonNull<WKDownload>| {
            // SAFETY: WebKit supplies the valid download, which holds its delegate weakly.
            unsafe {
                download
                    .as_ref()
                    .setDelegate(Some(ProtocolObject::from_ref(&*this)));
            }
        });
        // SAFETY: The checked selector, with a request it copies.
        unsafe {
            web.startDownloadUsingRequest_completionHandler(
                &NSURLRequest::requestWithURL(&url),
                &begun,
            );
        }
    }

    fn ended(&self, download: &WKDownload, saved: bool) {
        if let Some(url) = requested(download) {
            (self.ivars().ends)(url, None, saved);
        }
    }

    fn open(
        &self,
        view: &WKWebView,
        proposed: Option<&NSMenu>,
        element: Option<&AnyObject>,
        done: &Block<dyn Fn(*mut NSMenu)>,
    ) {
        let hit = element.and_then(|element| object(element, sel!(hitTestResult)));
        let (Some(proposed), Some(hit)) = (proposed, hit) else {
            let menu = proposed.map_or(std::ptr::null_mut(), |menu| {
                std::ptr::from_ref(menu).cast_mut()
            });
            done.call((menu,));
            return;
        };
        // SAFETY: Side-effect-free getters, the private one only where it exists.
        let target = unsafe {
            let known: bool = msg_send![&*hit, respondsToSelector: sel!(isContentEditable)];
            Target {
                local: self.ivars().local,
                page: view
                    .URL()
                    .and_then(|url| url.absoluteString())
                    .map(|url| url.to_string())
                    .unwrap_or_default(),
                link: hit_url(&hit, sel!(absoluteLinkURL)),
                image: hit_url(&hit, sel!(absoluteImageURL)),
                pixels: usable(proposed, COPY_IMAGE),
                editable: known && msg_send![&*hit, isContentEditable],
                selected: usable(proposed, COPY),
                selection: None,
                back: view.canGoBack(),
                forward: view.canGoForward(),
                inspect: usable(proposed, INSPECT),
            }
        };
        let sink = self.ivars().sink.clone();
        let (web, proposed, done) = (view.retain(), proposed.retain(), done.copy());
        let selected = target.selected;
        let show = move |selection| {
            let target = Target {
                selection,
                ..target.clone()
            };
            let menu = build(&web, &proposed, sections(&target, &sink.engine()), &sink);
            done.call((Retained::as_ptr(&menu).cast_mut(),));
        };
        let readable = selected
            && view.respondsToSelector(sel!(
                evaluateJavaScript:inFrame:inContentWorld:completionHandler:
            ));
        // Without the frame, the main frame would answer for a selection in another one.
        let Some(frame) = object(&hit, sel!(frameInfo))
            .and_then(|frame| frame.downcast::<WKFrameInfo>().ok())
            .filter(|_| readable)
        else {
            show(None);
            return;
        };
        let query = NSString::from_str(&format!(
            "(() => {{ const text = getSelection().toString(); return text.length <= {SELECTION} ? text : null; }})()"
        ));
        let read = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            // SAFETY: WebKit owns the result for the duration of this callback.
            let text = unsafe { value.as_ref() }
                .filter(|_| error.is_null())
                .and_then(|value| value.downcast_ref::<NSString>())
                .map(|text| text.to_string())
                .filter(|text| !text.is_empty());
            show(text);
        });
        // SAFETY: Availability-checked API and a constant script, in a world of its own where
        // the page cannot have replaced what it calls.
        unsafe {
            let world = WKContentWorld::defaultClientWorld(self.mtm());
            view.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                &query,
                Some(&frame),
                &world,
                Some(&read),
            );
        }
    }
}

struct Chosen {
    choices: Vec<Choice>,
    sink: Sink,
}

define_class!(
    // SAFETY: NSObject has no additional subclass requirements. AppKit sends
    // the action of a menu item on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Chosen]
    struct RucaMenuTarget;

    unsafe impl NSObjectProtocol for RucaMenuTarget {}

    impl RucaMenuTarget {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            let choice = usize::try_from(item.tag())
                .ok()
                .and_then(|at| self.ivars().choices.get(at));
            if let Some(choice) = choice {
                self.ivars().sink.tell(Told::Chosen(choice.clone()));
            }
        }
    }
);

fn build(
    web: &WKWebView,
    proposed: &NSMenu,
    sections: Vec<Vec<Item>>,
    sink: &Sink,
) -> Retained<NSMenu> {
    let mtm = web.mtm();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let choices = sections
        .iter()
        .flatten()
        .filter_map(|item| match &item.does {
            Does::Ours(choice) => Some(choice.clone()),
            _ => None,
        });
    let target = RucaMenuTarget::alloc(mtm).set_ivars(Chosen {
        choices: choices.collect(),
        sink: sink.clone(),
    });
    // SAFETY: NSObject's initializer.
    let target: Retained<RucaMenuTarget> = unsafe { msg_send![super(target), init] };
    if sections.iter().flatten().any(|i| i.does == Does::Undo) {
        let items = proposed.itemArray();
        let kinds: Vec<_> = items
            .iter()
            .map(|item| (!item.isSeparatorItem()).then(|| identifier(&item).is_some()))
            .collect();
        for item in items.iter().take(spelling(&kinds)) {
            proposed.removeItem(&item);
            menu.addItem(&item);
        }
    }
    // The view answers with what it knows and corrects the item once the page has told it.
    // SAFETY: WKWebView validates its own editing commands.
    let valid =
        |item: &NSMenuItem| -> bool { unsafe { msg_send![web, validateUserInterfaceItem: item] } };
    let undo: Option<Retained<AnyObject>> = object(web, sel!(undoManager));
    let mut tag = 0;
    for section in sections {
        if menu.numberOfItems() > 0 {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        for Item {
            label,
            does,
            enabled,
        } in section
        {
            let title = NSString::from_str(&label);
            if let Does::WebKit(name) = does {
                if let Some(item) = find(proposed, name) {
                    proposed.removeItem(&item);
                    item.setTitle(&title);
                    item.setEnabled(enabled);
                    menu.addItem(&item);
                }
                continue;
            }
            let item = NSMenuItem::new(mtm);
            item.setTitle(&title);
            item.setEnabled(enabled);
            // SAFETY: Every target implements the action it is given. An item holds its target
            // weakly, so ours is kept as the object it represents. The view and its undo
            // manager outlive a menu that only shows over the view.
            unsafe {
                match does {
                    Does::Ours(_) => {
                        item.setTarget(Some(&target));
                        item.setAction(Some(sel!(choose:)));
                        item.setRepresentedObject(Some(&target));
                        item.setTag(tag);
                        tag += 1;
                    }
                    Does::Edit(command) => {
                        item.setTarget(Some(web));
                        item.setAction(Some(command));
                        item.setEnabled(valid(&item));
                    }
                    Does::Undo => {
                        item.setTarget(undo.as_deref());
                        item.setAction(Some(sel!(undo)));
                        item.setEnabled(
                            undo.as_ref()
                                .is_some_and(|undo| msg_send![&**undo, canUndo]),
                        );
                    }
                    Does::Redo => {
                        item.setTarget(undo.as_deref());
                        item.setAction(Some(sel!(redo)));
                        item.setEnabled(
                            undo.as_ref()
                                .is_some_and(|undo| msg_send![&**undo, canRedo]),
                        );
                    }
                    Does::WebKit(_) => (),
                }
            }
            menu.addItem(&item);
        }
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(target: &Target) -> Vec<Vec<String>> {
        sections(target, "duckduckgo")
            .into_iter()
            .map(|section| section.into_iter().map(|item| item.label).collect())
            .collect()
    }

    fn does(target: &Target, label: &str) -> Option<Does> {
        sections(target, "duckduckgo")
            .into_iter()
            .flatten()
            .find(|item| item.label.starts_with(label))
            .map(|item| item.does)
    }

    fn web() -> Target {
        Target {
            page: "https://example.org/page".into(),
            inspect: true,
            ..Target::default()
        }
    }

    #[test]
    fn what_was_clicked_decides_the_items_and_the_page_items_stand_alone() {
        let plain = Target {
            back: true,
            ..web()
        };
        assert_eq!(
            labels(&plain),
            [
                vec!["Back", "Forward", "Reload"],
                vec!["Open Page In Default Browser", "Copy Page URL"],
                vec!["Inspect"],
            ]
        );
        let enabled: Vec<_> = sections(&plain, "google")[0]
            .iter()
            .map(|item| item.enabled)
            .collect();
        assert_eq!(enabled, [true, false, true]);
        let linked = Target {
            link: Some("https://other.example/a".into()),
            image: Some("https://cdn.example/a.png".into()),
            pixels: true,
            ..web()
        };
        assert_eq!(
            labels(&linked),
            [
                vec![
                    "Open Link In Ruca Browser",
                    "Open Link In Default Browser",
                    "Copy Link Address",
                ],
                vec![
                    "Open Image in New Tab",
                    "Save Image",
                    "Copy Image",
                    "Copy Image Address",
                ],
                vec!["Inspect"],
            ]
        );
        let open = Choice::Open {
            url: "https://other.example/a".into(),
            front: false,
        };
        assert_eq!(does(&linked, "Open Link In Ruca"), Some(Does::Ours(open)));
        let save = Choice::Save("https://cdn.example/a.png".into());
        assert_eq!(does(&linked, "Save Image"), Some(Does::Ours(save)));
        let field = Target {
            editable: true,
            selected: true,
            selection: Some("words".into()),
            ..web()
        };
        assert_eq!(
            labels(&field),
            [
                vec!["Undo", "Redo"],
                vec![
                    "Cut",
                    "Copy",
                    "Paste",
                    "Paste and Match Style",
                    "Select All"
                ],
                vec!["Search DuckDuckGo for “words”"],
                vec!["Inspect"],
            ]
        );
    }

    #[test]
    fn a_selection_is_copied_whole_and_searched_only_as_far_as_an_address_goes() {
        let select = |text: Option<&str>| Target {
            selected: true,
            selection: text.map(str::to_owned),
            ..web()
        };
        let text = " two\n  \u{202e}words & a long tail that goes on and on ";
        let target = select(Some(text));
        assert_eq!(
            labels(&target)[0],
            [
                "Copy",
                "Search DuckDuckGo for “two words & a long tail that go…”"
            ]
        );
        let copy = Choice::Copy(text.into(), "selection");
        assert_eq!(does(&target, "Copy"), Some(Does::Ours(copy)));
        let Some(Does::Ours(Choice::Open { url, front: true })) = does(&target, "Search") else {
            panic!("expected a search in a tab at the front")
        };
        assert!(url.starts_with("https://duckduckgo.com/?q=two%0A++%E2%80%AEwords+%26+a"));
        // Too long to search for, or for Ruca to take at all, it can still be copied.
        assert_eq!(labels(&select(Some(&"x".repeat(9000))))[0], ["Copy"]);
        assert_eq!(does(&select(None), "Copy"), Some(Does::WebKit(COPY)));
        // Blank text is no selection, and neither is one WebKit would not copy.
        assert_eq!(labels(&select(Some(" \n")))[0][0], "Back");
        let hidden = Target {
            selected: false,
            ..select(Some("•••"))
        };
        assert_eq!(labels(&hidden)[0][0], "Back");
    }

    #[test]
    fn unsafe_addresses_and_local_pages_get_no_way_out() {
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://user:pass@example.org/",
            "mailto:a@example.org",
            "ruca-file://workspace/a.html",
            "data:text/html,hi",
        ] {
            let target = Target {
                link: Some(bad.into()),
                ..web()
            };
            assert_eq!(labels(&target)[0][0], "Back", "{bad}");
            let target = Target {
                image: Some(bad.into()),
                ..web()
            };
            assert_eq!(labels(&target)[0], ["Copy Image"], "{bad}");
        }
        // An image within its own address has no page to open, and one too long is left alone.
        let mut inline = Target {
            image: Some("data:image/png;base64,AAAA".into()),
            ..web()
        };
        assert_eq!(
            labels(&inline)[0],
            ["Save Image", "Copy Image", "Copy Image Address"]
        );
        inline.image = Some(format!("data:image/png;base64,{}", "A".repeat(IMAGE)));
        assert_eq!(labels(&inline)[0], ["Copy Image"]);

        let local = Target {
            local: true,
            page: "ruca-file://workspace/a.html".into(),
            ..Target::default()
        };
        assert_eq!(labels(&local), [["Back", "Forward", "Reload"]]);
        let local = Target {
            link: Some("https://example.org/?read=secret".into()),
            image: Some("data:image/png;base64,AAAA".into()),
            selected: true,
            selection: Some("secret".into()),
            ..local
        };
        assert_eq!(
            labels(&local),
            [["Copy Link Address"], ["Copy Image"], ["Copy"]]
        );
    }

    #[test]
    fn only_webkits_leading_unnamed_groups_are_spelling() {
        let (named, unnamed, line) = (Some(true), Some(false), None);
        let look = [named, named, line, named];
        let misspelled = [unnamed, unnamed, line, unnamed, unnamed, line];
        assert_eq!(spelling(&[&misspelled[..], &look].concat()), 5);
        assert_eq!(spelling(&look), 0);
        // A password field starts with Cut, which has no name, beside Copy, which has one.
        assert_eq!(spelling(&[unnamed, named, named, line, named]), 0);
        assert_eq!(spelling(&[unnamed]), 0);
        assert_eq!(spelling(&[]), 0);
    }
}
