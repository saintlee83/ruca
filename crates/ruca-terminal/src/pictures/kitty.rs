//! kitty's graphics protocol, as much of it as Orca knows: pictures that come with the output,
//! shown at the cursor or by placeholder characters, and taken away again. An output may also
//! name a file or shared memory of this computer. It is not read, and not deleted.
use super::*;

/// How many images are kept by their number, as in Orca, and how many places of one that
/// placeholder characters can show.
const IMAGES: usize = 256;

/// The part before the data: `key=value` pairs.
#[derive(Clone, Debug)]
pub(super) struct Command(String);

impl Command {
    fn get(&self, key: char) -> Option<&str> {
        let mut pairs = self.0.rsplit(',').filter_map(|pair| pair.split_once('='));
        pairs.find_map(|(name, value)| name.chars().eq([key]).then_some(value))
    }

    fn number(&self, key: char) -> Option<u32> {
        self.get(key)?.parse().ok()
    }

    /// A number that means nothing when it is zero.
    fn count(&self, key: char) -> Option<u32> {
        self.number(key).filter(|count| *count > 0)
    }

    /// The answer about this image, unless the program does not want it.
    fn answer(&self, image: Option<u32>, result: Result<(), &str>) -> String {
        let quiet = self.number('q').unwrap_or(0);
        let Some(image) = image.filter(|_| quiet < if result.is_ok() { 1 } else { 2 }) else {
            return String::new();
        };
        let placement = self
            .count('p')
            .filter(|_| self.get('a') == Some("p"))
            .map(|number| format!(",p={number}"))
            .unwrap_or_default();
        let result = result.err().unwrap_or("OK");
        format!("\x1b_Gi={image}{placement};{result}\x1b\\")
    }
}

#[derive(Clone)]
pub(super) struct Stored {
    id: u32,
    size: [u32; 2],
    /// None for the owner of a session, and once other pictures took its memory.
    image: Option<Arc<Image>>,
    virtuals: Vec<Virtual>,
}

/// A place that placeholder characters show.
#[derive(Clone)]
struct Virtual {
    placement: u32,
    picture: Arc<Picture>,
    cells: [u16; 2],
}

#[derive(Clone, Default)]
pub(super) struct Store {
    /// The images that have a number, the oldest first.
    pub(super) images: Vec<Stored>,
    /// A picture that comes in parts.
    pub(super) pending: Option<(Command, Vec<u8>)>,
}

impl Store {
    pub(super) fn give_up(&mut self, image: &Weak<Image>) {
        for stored in &mut self.images {
            if stored
                .image
                .as_ref()
                .is_some_and(|kept| std::ptr::eq(Arc::as_ptr(kept), image.as_ptr()))
            {
                stored.image = None;
                stored.virtuals.clear();
            }
        }
    }

    pub(super) fn placeholder(&self, image: u32) -> Option<(&Picture, [u16; 2])> {
        let stored = self.images.iter().find(|stored| stored.id == image)?;
        // shortcut: the first place, as the color of an underline, which can name another one,
        // is not kept. Do that when a program shows one image in two sizes this way.
        let place = stored.virtuals.first()?;
        Some((&place.picture, place.cells))
    }

    pub(super) fn has_placeholders(&self) -> bool {
        self.images.iter().any(|stored| !stored.virtuals.is_empty())
    }
}

/// How many bytes base64 stands for.
fn decoded(data: &[u8]) -> u64 {
    let padding = data.iter().rev().take_while(|b| **b == b'=').count();
    (data.len() - padding) as u64 * 3 / 4
}

/// The image in `data`, or why it is none.
fn read(command: &Command, data: Vec<u8>) -> Result<Image, &'static str> {
    let zlib = command.get('o') == Some("z");
    let (format, size) = match command.number('f').unwrap_or(32) {
        100 => {
            let file = DecoderReader::new(&data[..], &BASE64);
            let size = if zlib {
                size::of(ZlibDecoder::new(file), true)
            } else {
                size::of(file, true)
            };
            (Format::File, size.ok_or("EINVAL:not a PNG")?)
        }
        depth @ (24 | 32) => {
            let (Some(width), Some(height)) = (command.count('s'), command.count('v')) else {
                return Err("EINVAL:width and height required for raw pixel data");
            };
            let needed = u64::from(width) * u64::from(height);
            if !zlib && decoded(&data) < needed.saturating_mul(u64::from(depth / 8)) {
                return Err("EINVAL:insufficient pixel data");
            }
            let format = if depth == 24 {
                Format::Rgb
            } else {
                Format::Rgba
            };
            (format, [width, height])
        }
        _ => return Err("EINVAL:unsupported format"),
    };
    if !fits(size) {
        return Err("EINVAL:image exceeds pixel limit");
    }
    Ok(Image {
        size,
        format,
        zlib,
        data: Mutex::new(data),
    })
}

/// Where a command wants an image: the part of it, and the cells for that.
fn layout(command: &Command, size: [u32; 2], cell: [f32; 2]) -> Option<Layout> {
    let part = |from: char, length: char, whole: u32| {
        let from = command.number(from).unwrap_or(0);
        let left = whole.checked_sub(from).filter(|left| *left > 0)?;
        Some((from, command.count(length).unwrap_or(left).min(left)))
    };
    let ((x, width), (y, height)) = (part('x', 'w', size[0])?, part('y', 'h', size[1])?);
    let share = |value: u32, at: usize| value as f32 / size[at] as f32;
    let cols = command.count('c').map(|cols| cols as f32);
    let rows = command.count('r').map(|rows| rows as f32);
    let natural = [width as f32 / cell[0], height as f32 / cell[1]];
    // One of the two follows from the other, in whole cells. A picture fills them.
    let [mut wide, mut high] = match (cols, rows) {
        (None, None) => natural,
        (Some(cols), Some(rows)) => [cols, rows],
        (Some(cols), None) => [
            cols,
            (cols * natural[1] / natural[0] - 0.001).ceil().max(1.0),
        ],
        (None, Some(rows)) => [
            (rows * natural[0] / natural[1] - 0.001).ceil().max(1.0),
            rows,
        ],
    };
    if wide * cell[0] * high * cell[1] > PIXELS as f32 {
        return None;
    }
    let mut area = [0.0, 0.0, wide, high];
    if command.number('U') == Some(1) {
        // The characters keep the shape of the picture, and it stands in their middle.
        let scale = (wide / natural[0]).min(high / natural[1]);
        let [width, height] = natural.map(|side| side * scale);
        area = [(wide - width) / 2.0, (high - height) / 2.0, width, height];
    } else {
        for (at, (key, side)) in [('X', &mut wide), ('Y', &mut high)].into_iter().enumerate() {
            let offset = command.number(key).unwrap_or(0) as f32;
            area[at] = offset.min(cell[at] - 1.0).max(0.0) / cell[at];
            if [cols, rows][at].is_none() {
                *side += area[at];
            }
        }
    }
    Some(Layout {
        cols: cells(wide),
        rows: cells(high),
        area,
        part: [share(x, 0), share(y, 1), share(width, 0), share(height, 1)],
        under_text: command.get('z').is_some_and(|z| z.starts_with('-')),
    })
}

impl Pictures {
    pub(super) fn kitty(
        &mut self,
        screen: &mut Screen,
        cell: [f32; 2],
        mut data: Vec<u8>,
    ) -> String {
        let end = data.iter().position(|b| *b == b';').unwrap_or(data.len());
        if end > 512 {
            return String::new();
        }
        let mut payload = data.split_off((end + 1).min(data.len()));
        let mut command = Command(String::from_utf8_lossy(&data[..end]).into_owned());
        let mut id = command.count('i');
        if id.is_some() && command.get('I').is_some() {
            return command.answer(id, Err("EINVAL:cannot specify both i and I keys"));
        }
        let more = command.number('m') == Some(1);
        // What goes on says little more than that. The rest of a picture whose program was
        // stopped does not become a part of the next one.
        let starts = "afotsv".chars().any(|key| command.get(key).is_some());
        let goes_on =
            |(first, _): &mut (Command, _)| !starts && (id.is_none() || id == first.count('i'));
        if let Some((first, mut whole)) = self.kitty.pending.take_if(goes_on) {
            whole.append(&mut payload);
            if whole.len() > DATA {
                return String::new();
            }
            id = first.count('i');
            (command, payload) = (first, whole);
        }
        let action = command.get('a').unwrap_or("t").to_owned();
        if more && matches!(&*action, "t" | "T" | "q") {
            self.kitty.pending = Some((command, payload));
            return String::new();
        }
        let elsewhere = command.get('t').is_some_and(|medium| medium != "d");
        match &*action {
            "d" => {
                self.delete(&command);
                String::new()
            }
            "p" => {
                let done = self.show(screen, cell, &command);
                command.answer(id, done)
            }
            "t" | "T" | "q" if elsewhere => {
                let id = id.or((action == "q").then_some(0));
                command.answer(id, Err("EINVAL:unsupported transmission medium"))
            }
            "q" => {
                let png = command.number('f') == Some(100);
                let done = if payload.is_empty() || png {
                    Ok(())
                } else {
                    read(&command, payload).map(drop)
                };
                command.answer(Some(id.unwrap_or(0)), done)
            }
            "t" | "T" => {
                let done = read(&command, payload).and_then(|image| {
                    let size = image.size;
                    if let Some(id) = id {
                        self.forget(id);
                    }
                    let image = self.keep(image);
                    let Some(id) = id else {
                        // Nothing can name it later.
                        return self.show_once(screen, cell, &command, size, image.as_ref());
                    };
                    if self.kitty.images.len() >= IMAGES {
                        self.kitty.images.remove(0);
                    }
                    self.kitty.images.push(Stored {
                        id,
                        size,
                        image,
                        virtuals: Vec::new(),
                    });
                    match &*action {
                        "T" => self.show(screen, cell, &command),
                        _ => Ok(()),
                    }
                });
                command.answer(id, done)
            }
            _ => command.answer(id, Err("EINVAL:unsupported action")),
        }
    }

    /// The memory entry of a stored image.
    fn kept(&mut self, image: &Arc<Image>) -> Option<&mut Kept> {
        let mut kept = self.kept.iter_mut();
        kept.find(|kept| std::ptr::eq(kept.image.as_ptr(), Arc::as_ptr(image)))
    }

    /// Deletes an image and all its pictures.
    fn forget(&mut self, id: u32) {
        let at = self.kitty.images.iter().position(|stored| stored.id == id);
        if let Some(stored) = at.map(|at| self.kitty.images.remove(at))
            && let Some(kept) = stored.image.as_ref().and_then(|image| self.kept(image))
        {
            kept.delete(|_| true);
        }
    }

    fn show_once(
        &mut self,
        screen: &mut Screen,
        cell: [f32; 2],
        command: &Command,
        size: [u32; 2],
        image: Option<&Arc<Image>>,
    ) -> Result<(), &'static str> {
        let layout = layout(command, size, cell).ok_or("EINVAL:image rendering failed")?;
        let cursor = if command.number('C') == Some(1) {
            PictureCursor::Stay
        } else {
            PictureCursor::Behind
        };
        let placement = command.number('p').unwrap_or(0);
        self.place(screen, image, layout, Some(placement), cursor);
        Ok(())
    }

    /// Shows a stored image, at the cursor or for placeholder characters.
    fn show(
        &mut self,
        screen: &mut Screen,
        cell: [f32; 2],
        command: &Command,
    ) -> Result<(), &'static str> {
        let images = &mut self.kitty.images;
        let Some(stored) = images.iter_mut().find(|s| Some(s.id) == command.count('i')) else {
            return Err("ENOENT:image not found");
        };
        let placement = command.number('p').unwrap_or(0);
        let (size, image) = (stored.size, stored.image.clone());
        if command.number('U') == Some(1) {
            let layout = layout(command, size, cell).ok_or("EINVAL:image rendering failed")?;
            stored.virtuals.retain(|place| place.placement != placement);
            if stored.virtuals.len() >= IMAGES {
                return Err("EINVAL:image rendering failed");
            }
            stored.virtuals.push(Virtual {
                placement,
                picture: layout.picture(image.as_ref()),
                cells: [layout.cols, layout.rows],
            });
            return Ok(());
        }
        if placement != 0
            && let Some(kept) = image.as_ref().and_then(|image| self.kept(image))
        {
            // With the same number it moves.
            kept.delete(|number| number == Some(placement));
        }
        self.show_once(screen, cell, command, size, image.as_ref())
    }

    fn delete(&mut self, command: &Command) {
        let selector = command.get('d').unwrap_or("a");
        match selector {
            "a" | "A" => {
                // Also those without a number.
                for kept in &mut self.kept {
                    kept.delete(|number| number.is_some());
                }
                if selector == "A" {
                    self.kitty.pending = None;
                    self.kitty
                        .images
                        .retain(|stored| !stored.virtuals.is_empty());
                }
            }
            "i" | "I" => {
                let (id, placement) = (command.count('i'), command.count('p'));
                let images = &mut self.kitty.images;
                let Some(at) = images.iter().position(|stored| Some(stored.id) == id) else {
                    return;
                };
                let stored = &mut images[at];
                stored
                    .virtuals
                    .retain(|place| placement.is_some_and(|number| number != place.placement));
                let unused = stored.virtuals.is_empty();
                let image = stored.image.clone();
                if let Some(kept) = image.as_ref().and_then(|image| self.kept(image)) {
                    kept.delete(|number| placement.is_none() || number == placement);
                }
                if selector == "I" && unused {
                    self.kitty.images.remove(at);
                }
            }
            _ => {}
        }
    }
}
