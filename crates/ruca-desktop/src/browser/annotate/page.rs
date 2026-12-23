//! The element picker's hold on one web view. The script reads the page from a content world
//! of its own, and the outline and the numbers are native views over the page, so nothing of
//! either is in the document for the page to find, copy or move.
use block2::RcBlock;
use objc2::{MainThreadOnly, rc::Retained, runtime::AnyObject, sel};
use objc2_app_kit::{NSBox, NSBoxType, NSColor, NSFont, NSImage, NSTextField, NSTitlePosition};
use objc2_foundation::{NSError, NSNumber, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use objc2_web_kit::{WKContentWorld, WKSnapshotConfiguration, WKWebView};
use std::cell::RefCell;

const SCRIPT: &str = include_str!("picker.js");
/// Bytes of a script's answer that are read at all.
const ANSWER: usize = 256 << 10;
/// A picture's widest side in points, before the screen's scale.
const WIDE: f64 = 1000.0;
const MARK: f64 = 18.0;

/// A place in the page, in the page's own pixels from the top left of what is in view.
pub type Place = [f64; 4];

pub struct Overlay {
    web: Retained<WKWebView>,
    outline: Retained<NSBox>,
    marks: RefCell<Vec<(Retained<NSTextField>, Retained<NSBox>)>>,
}

/// A number at its element, with an outline round one that is selected.
pub struct Mark {
    pub number: usize,
    pub place: Place,
    pub selected: bool,
}

#[derive(serde::Deserialize)]
struct Hit {
    rect: Place,
}

/// `rect` in the view's points as far as it is in view, or none when none of it is.
fn within(web: &WKWebView, rect: Place) -> Option<NSRect> {
    // SAFETY: A side-effect-free getter.
    let zoom = unsafe { web.pageZoom() };
    let size = web.bounds().size;
    let [x, y, width, height] = rect.map(|n| n * zoom);
    let (left, top) = (x.max(0.0), y.max(0.0));
    let (right, bottom) = ((x + width).min(size.width), (y + height).min(size.height));
    // False for what is not a number, too.
    (right - left >= 1.0 && bottom - top >= 1.0).then(|| {
        NSRect::new(
            NSPoint::new(left, top),
            NSSize::new(right - left, bottom - top),
        )
    })
}

fn ask(web: &WKWebView, call: &str, done: impl Fn(Option<String>) + 'static) {
    let body = format!("{SCRIPT}\nreturn picker.{call};");
    // `Overlay::new` checked the selector. The script is constant but for numbers.
    run(web, &body, ANSWER, done);
}

/// Runs the function `body` in the main frame, in a world the page has no part in, and gives
/// the text it returns up to `limit` bytes. The caller knows that this system has the method.
pub fn run(web: &WKWebView, body: &str, limit: usize, done: impl Fn(Option<String>) + 'static) {
    let body = NSString::from_str(body);
    let answer = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
        // SAFETY: WebKit owns the result for the duration of this callback.
        let text = unsafe { value.as_ref() }
            .filter(|_| error.is_null())
            .and_then(|value| value.downcast_ref::<NSString>())
            .filter(|text| text.len() <= limit)
            .map(|text| text.to_string());
        done(text);
    });
    // SAFETY: The caller checked the selector. WebKit copies the script and the block.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &body,
            None,
            None,
            &WKContentWorld::defaultClientWorld(web.mtm()),
            Some(&answer),
        );
    }
}

impl Overlay {
    /// None where the system's WebKit is too old for it.
    pub fn new(web: Retained<WKWebView>) -> Option<Self> {
        let known = web.respondsToSelector(sel!(
            callAsyncJavaScript:arguments:inFrame:inContentWorld:completionHandler:
        )) && web.respondsToSelector(sel!(pageZoom));
        if !known {
            return None;
        }
        Some(Self {
            outline: outline(&web),
            web,
            marks: RefCell::default(),
        })
    }

    /// Outlines the element under the pointer while `live`.
    pub fn hover(&self, live: impl Fn() -> bool + 'static) {
        let Some(at) = self.pointer() else {
            self.outline.setHidden(true);
            return;
        };
        let [x, y] = self.page_point(at);
        self.point_out(&format!("hover({x}, {y})"), live);
    }

    /// Outlines the element that is `way` of the outlined one in the document while `live`.
    pub fn step(&self, way: &'static str, live: impl Fn() -> bool + 'static) {
        let [x, y] = self.page_point(self.aim());
        self.point_out(&format!("step('{way}', {x}, {y})"), live);
    }

    /// Where a key picks, once there is something outlined.
    pub fn aimed(&self) -> Option<(f64, f64)> {
        (!self.outline.isHidden()).then(|| self.aim())
    }

    /// The pointer's place, or the middle of the view for one that is elsewhere.
    fn aim(&self) -> (f64, f64) {
        let size = self.web.bounds().size;
        self.pointer()
            .unwrap_or((size.width / 2.0, size.height / 2.0))
    }

    fn pointer(&self) -> Option<(f64, f64)> {
        let at = self.web.window()?.mouseLocationOutsideOfEventStream();
        let at = self.web.convertPoint_fromView(at, None);
        let size = self.web.bounds().size;
        ((0.0..size.width).contains(&at.x) && (0.0..size.height).contains(&at.y))
            .then_some((at.x, at.y))
    }

    fn point_out(&self, call: &str, live: impl Fn() -> bool + 'static) {
        let (web, outline) = (self.web.clone(), self.outline.clone());
        ask(&self.web, call, move |answer| {
            if live() {
                let hit = answer.and_then(|json| serde_json::from_str::<Hit>(&json).ok());
                frame(&outline, hit.and_then(|hit| within(&web, hit.rect)));
            }
        });
    }

    fn page_point(&self, (x, y): (f64, f64)) -> [f64; 2] {
        // SAFETY: A side-effect-free getter.
        let zoom = unsafe { self.web.pageZoom() };
        [x / zoom, y / zoom]
    }

    /// Reads the element at `at`, a point of the view, and takes the picture of what is in
    /// view of it, as TIFF. The element is known to the page's picker as `id` from then on.
    pub fn pick(
        &self,
        id: u64,
        at: (f64, f64),
        done: impl Fn(Option<String>, Option<Vec<u8>>) + 'static,
    ) {
        let [x, y] = self.page_point(at);
        let web = self.web.clone();
        let done = std::rc::Rc::new(done);
        ask(&self.web, &format!("pick({id}, {x}, {y})"), move |answer| {
            let rect = answer
                .as_deref()
                .and_then(|json| serde_json::from_str::<Hit>(json).ok())
                .and_then(|hit| within(&web, hit.rect));
            let Some(rect) = rect else {
                done(answer, None);
                return;
            };
            let done = done.clone();
            snapshot(&web, rect, move |picture| done(answer.clone(), picture));
        });
    }

    /// Takes the picture of all that is in view, as TIFF.
    pub fn capture(&self, done: impl Fn(Option<Vec<u8>>) + 'static) {
        snapshot(&self.web, self.web.bounds(), done);
    }

    /// Tells where the elements of `ids` are, once any has moved or gone.
    pub fn track(&self, ids: &[u64], fresh: bool, done: impl Fn(Option<String>) + 'static) {
        ask(&self.web, &format!("track({ids:?}, {fresh})"), done);
    }

    pub fn clear(&self) {
        self.outline.setHidden(true);
    }

    /// Puts each number at its element, and the outline round the picked one if there is one.
    /// Without one the outline is the pointer's, and stays.
    pub fn show(&self, marks: &[Mark], picked: Option<Option<Place>>) {
        if let Some(picked) = picked {
            frame(
                &self.outline,
                picked.and_then(|rect| within(&self.web, rect)),
            );
        }
        let mut shown = self.marks.borrow_mut();
        while shown.len() > marks.len() {
            if let Some((label, edge)) = shown.pop() {
                label.removeFromSuperview();
                edge.removeFromSuperview();
            }
        }
        for (at, wanted) in marks.iter().enumerate() {
            if at == shown.len() {
                let edge = outline(&self.web);
                let mark = NSTextField::labelWithString(&NSString::new(), self.web.mtm());
                mark.setFont(Some(&NSFont::boldSystemFontOfSize(12.0)));
                mark.setTextColor(Some(&NSColor::whiteColor()));
                mark.setBackgroundColor(Some(&NSColor::systemBlueColor()));
                mark.setDrawsBackground(true);
                self.web.addSubview(&mark);
                shown.push((mark, edge));
            }
            let (mark, edge) = &shown[at];
            mark.setStringValue(&NSString::from_str(&format!(" {} ", wanted.number)));
            mark.sizeToFit();
            let place = within(&self.web, wanted.place);
            frame(edge, place.filter(|_| wanted.selected));
            mark.setHidden(place.is_none());
            if let Some(place) = place {
                // The view does not clip what is over it.
                let size = self.web.bounds().size;
                mark.setFrameOrigin(NSPoint::new(
                    place.origin.x.min(size.width - MARK * 1.5).max(0.0),
                    place.origin.y.min(size.height - MARK).max(0.0),
                ));
            }
        }
    }
}

/// Gives the picture of `rect`, which lies within the view, as TIFF.
fn snapshot(web: &WKWebView, rect: NSRect, done: impl Fn(Option<Vec<u8>>) + 'static) {
    let taken = RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
        // SAFETY: WebKit owns the image for the duration of this callback.
        let picture = unsafe { image.as_ref() }
            .and_then(NSImage::TIFFRepresentation)
            .map(|data| data.to_vec());
        done(picture);
    });
    // SAFETY: A rectangle within the view's bounds, on the main thread.
    unsafe {
        let config = WKSnapshotConfiguration::new(web.mtm());
        config.setRect(rect);
        if rect.size.width > WIDE {
            config.setSnapshotWidth(Some(&NSNumber::new_f64(WIDE)));
        }
        web.takeSnapshotWithConfiguration_completionHandler(Some(&config), &taken);
    }
}

/// A hidden outline over the page.
fn outline(web: &WKWebView) -> Retained<NSBox> {
    let outline = NSBox::new(web.mtm());
    outline.setBoxType(NSBoxType::Custom);
    outline.setTitlePosition(NSTitlePosition::NoTitle);
    outline.setBorderWidth(2.0);
    outline.setBorderColor(&NSColor::systemBlueColor());
    outline.setFillColor(&NSColor::systemBlueColor().colorWithAlphaComponent(0.15));
    outline.setHidden(true);
    web.addSubview(&outline);
    outline
}

fn frame(outline: &NSBox, rect: Option<NSRect>) {
    outline.setHidden(rect.is_none());
    if let Some(rect) = rect {
        outline.setFrame(rect);
    }
}
