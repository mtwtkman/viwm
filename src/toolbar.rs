use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use font8x8::{UnicodeFonts, BASIC_FONTS};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorRenderElement,
                surface::WaylandSurfaceRenderElement,
                utils::CropRenderElement,
                Kind,
            },
            gles::{GlesError, GlesRenderer},
            ImportAll, ImportMem,
        },
    },
    utils::{Rectangle, Transform},
};

use crate::{
    appearance::{self, Appearance},
    bluetooth::Bluetooth,
    icons::{
        BATTERY_CHARGING, BATTERY_ICON_SIZE, BATTERY_OUTLINE, BLUETOOTH_OFF, BLUETOOTH_ON,
        HEADPHONES, HEADPHONES_OFF, NETWORK_OFFLINE, NETWORK_WIFI, NETWORK_WIRED, RESOURCE_LOAD,
        RESOURCE_MEMORY, RESOURCE_TEMPERATURE, VOLUME_HIGH, VOLUME_OFF,
    },
    input::InputMode,
    network::Network,
    power::Battery,
    resources::Resources,
    volume::Volume,
    ViWm,
};

// The right rail has no reserved width for absent widgets and exactly one
// 3px gap after each visible widget (including the gap before the clock).
const GAP: i32 = 3;
const PAD: i32 = 8;
const WIDGET_COUNT: usize = 7;
type Widgets = [Option<HoverDetail>; WIDGET_COUNT];

impl Appearance {
    fn icon_size(self) -> i32 {
        self.font_size
    }

    fn clock_width(self) -> i32 {
        16 * self.cell_width + PAD
    }

    fn clock_min_width(self) -> i32 {
        self.clock_width() + 120
    }

    fn widget_width(self, detail: HoverDetail) -> i32 {
        let characters = detail.value_len();
        self.icon_size()
            + GAP
            + if characters == 0 {
                0
            } else {
                GAP + characters * self.cell_width
            }
    }
}

pub(crate) fn resource_fits(width: i32, output_height: i32) -> bool {
    let style = appearance::current();
    width >= style.clock_min_width() + style.icon_size() + 2 * GAP + 2 * style.cell_width
        && height(output_height) > 0
}

fn digits(value: u32) -> i32 {
    value.checked_ilog10().unwrap_or(0) as i32 + 1
}

fn visible_widgets(
    style: Appearance,
    width: i32,
    resources: Resources,
    volume: Option<Volume>,
    bluetooth: Option<Bluetooth>,
    network: Option<Network>,
    battery: Option<Battery>,
) -> Widgets {
    // Retain the previous narrow-output preference: battery, network,
    // volume, Bluetooth, then individual resource metrics.
    let mut widgets = [
        resources
            .memory_percent
            .map(|v| HoverDetail::Memory(v, resources.memory_mib)),
        resources
            .load_hundredths
            .map(|v| HoverDetail::Load(v, resources.load_5_15)),
        resources.temperature_c.map(HoverDetail::Temperature),
        volume.map(HoverDetail::Volume),
        bluetooth.map(HoverDetail::Bluetooth),
        network.map(HoverDetail::Network),
        battery.map(HoverDetail::Battery),
    ];
    let mut available = width - style.clock_min_width();
    for index in [6, 5, 3, 4, 0, 1, 2] {
        if let Some(detail) = widgets[index] {
            let required = style.widget_width(detail);
            if available >= required {
                available -= required;
            } else {
                widgets[index] = None;
            }
        }
    }
    widgets
}

fn detail_display_changed(value: Option<HoverDetail>, previous: Option<HoverDetail>) -> bool {
    match (value, previous) {
        (Some(HoverDetail::Memory(a, _)), Some(HoverDetail::Memory(b, _))) => a != b,
        (Some(HoverDetail::Load(a, _)), Some(HoverDetail::Load(b, _))) => a != b,
        (a, b) => a != b,
    }
}

fn widget_display_changed(value: Widgets, previous: Widgets) -> bool {
    value
        .into_iter()
        .zip(previous)
        .any(|(value, previous)| detail_display_changed(value, previous))
}

fn load_label(load: u32) -> String {
    if load >= 100_000 {
        "999+".into()
    } else {
        format!("{}.{:02}", load / 100, load % 100)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HoverDetail {
    Memory(u8, Option<(u64, u64)>),
    Load(u32, Option<(u32, u32)>),
    Temperature(i16),
    Volume(Volume),
    Bluetooth(Bluetooth),
    Network(Network),
    Battery(Battery),
}

impl HoverDetail {
    fn value_len(self) -> i32 {
        match self {
            Self::Memory(percent, _) => digits(percent.into()) + 1,
            Self::Load(load, _) if load >= 100_000 => 4,
            Self::Load(load, _) => digits(load / 100) + 3,
            Self::Temperature(temp) => digits(temp.unsigned_abs().into()) + i32::from(temp < 0) + 1,
            Self::Volume(volume) => volume.label_len(),
            Self::Battery(battery) => digits(battery.percent().into()) + 1,
            Self::Bluetooth(_) | Self::Network(_) => 0,
        }
    }

    fn foreground(self, style: Appearance, mode_foreground: [u8; 4]) -> [u8; 4] {
        match self {
            Self::Memory(percent, _) => style.memory_colors.select(i32::from(percent)),
            // Hundredths of the 1m system load / online CPU count = percent of
            // logical CPU capacity. This is still load, not utilization.
            Self::Load(load, _) => style.cpu_colors.select((load / style.cpu_count) as i32),
            Self::Temperature(temp) => style.temperature_colors.select(i32::from(temp)),
            Self::Battery(battery) => style.battery_color(battery.percent()),
            _ => mode_foreground,
        }
    }

    fn icon(self) -> &'static [u32; BATTERY_ICON_SIZE] {
        match self {
            Self::Memory(..) => &RESOURCE_MEMORY,
            Self::Load(..) => &RESOURCE_LOAD,
            Self::Temperature(_) => &RESOURCE_TEMPERATURE,
            Self::Volume(volume) => match (volume.is_bluetooth(), volume.is_muted()) {
                (true, true) => &HEADPHONES_OFF,
                (true, false) => &HEADPHONES,
                (false, true) => &VOLUME_OFF,
                (false, false) => &VOLUME_HIGH,
            },
            Self::Bluetooth(Bluetooth::Unblocked) => &BLUETOOTH_ON,
            Self::Bluetooth(Bluetooth::Blocked) => &BLUETOOTH_OFF,
            Self::Network(Network::Wifi) => &NETWORK_WIFI,
            Self::Network(Network::Wired) => &NETWORK_WIRED,
            Self::Network(Network::Offline) => &NETWORK_OFFLINE,
            Self::Battery(battery) if battery.show_power_icon() => &BATTERY_CHARGING,
            Self::Battery(_) => &BATTERY_OUTLINE,
        }
    }

    fn value(self) -> String {
        match self {
            Self::Memory(percent, _) => format!("{percent}%"),
            Self::Load(load, _) => load_label(load),
            Self::Temperature(temp) => format!("{temp}C"),
            Self::Volume(volume) => volume.label(),
            Self::Battery(battery) => format!("{}%", battery.percent()),
            Self::Bluetooth(_) | Self::Network(_) => String::new(),
        }
    }

    fn label(self) -> String {
        match self {
            Self::Memory(percent, Some((used, total))) => {
                format!("RAM {used}/{total} MiB ({percent}%)")
            }
            Self::Memory(percent, None) => format!("RAM used {percent}%"),
            Self::Load(one, Some((five, fifteen))) => format!(
                "Load 1/5/15m: {} / {} / {}",
                load_label(one),
                load_label(five),
                load_label(fifteen)
            ),
            Self::Load(one, None) => format!("Load 1m: {}", load_label(one)),
            Self::Temperature(temp) => format!("CPU sensor: {temp} C"),
            Self::Volume(volume) => format!(
                "{} volume {}{}",
                if volume.is_bluetooth() {
                    "Bluetooth output"
                } else {
                    "Output"
                },
                volume.label(),
                if volume.is_muted() { " (muted)" } else { "" }
            ),
            Self::Bluetooth(Bluetooth::Unblocked) => "Bluetooth radio unblocked".into(),
            Self::Bluetooth(Bluetooth::Blocked) => "Bluetooth radio blocked".into(),
            Self::Network(Network::Wifi) => "Wi-Fi link active".into(),
            Self::Network(Network::Wired) => "Wired link active".into(),
            Self::Network(Network::Offline) => "Network link disconnected".into(),
            Self::Battery(battery) => format!(
                "Battery {}% ({}{})",
                battery.percent(),
                battery.status_label(),
                if battery.external_power() {
                    ", external power"
                } else {
                    ""
                }
            ),
        }
    }
}

const MINUTE: Duration = Duration::from_secs(60);

fn minute_remainder(elapsed: Duration) -> Duration {
    Duration::new(elapsed.as_secs() % MINUTE.as_secs(), elapsed.subsec_nanos())
}

fn local_clock(seconds: u64) -> String {
    let Ok(seconds) = libc::time_t::try_from(seconds) else {
        return String::new();
    };
    let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
    // localtime_r writes only to our own tm; it initializes it on success.
    unsafe {
        if libc::localtime_r(&seconds, time.as_mut_ptr()).is_null() {
            return String::new();
        }
        let time = time.assume_init();
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            time.tm_year + 1900,
            time.tm_mon + 1,
            time.tm_mday,
            time.tm_hour,
            time.tm_min
        )
    }
}
const TEXT: [u8; 4] = Appearance::DEFAULT.insert_foreground;
const ERROR_TEXT: [u8; 4] = [0xff, 0xb4, 0x9d, 0xff];

pub(crate) fn display_title(title: &str) -> String {
    let mut glyphs = title.trim().chars().map(|c| {
        if c.is_whitespace() || c.is_control() {
            ' '
        } else {
            c
        }
    });
    let mut text: String = glyphs.by_ref().take(512).collect();
    if glyphs.next().is_some() {
        text.push_str("...");
    }
    text
}

pub(crate) fn height(output_height: i32) -> i32 {
    let height = appearance::current().height;
    if output_height > height {
        height
    } else {
        0
    }
}

smithay::backend::renderer::element::render_elements! {
    pub(crate) DesktopOverlay<R> where R: ImportMem + ImportAll;
    Memory=MemoryRenderBufferRenderElement<R>,
    Cursor=SolidColorRenderElement,
    Surface=WaylandSurfaceRenderElement<R>,
    CroppedSurface=CropRenderElement<WaylandSurfaceRenderElement<R>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ToolbarMode {
    Insert,
    Normal,
    Command,
}

impl ToolbarMode {
    fn current(input: InputMode, command: Option<&str>) -> Self {
        if command.is_some() {
            return Self::Command;
        }
        match input {
            InputMode::Insert => Self::Insert,
            InputMode::Normal => Self::Normal,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WorkspaceIndicator {
    number: u32,
    active: bool,
    minimized: bool,
}

impl WorkspaceIndicator {
    fn width(self, style: Appearance) -> i32 {
        let digits =
            self.number.checked_ilog10().unwrap_or(0) as i32 + 1 + i32::from(self.minimized);
        // A square at ordinary font sizes; accommodate wider custom fonts
        // and multi-digit workspace numbers rather than clipping their labels.
        style.height.max(digits * style.cell_width + 4)
    }

    fn colors(self, style: Appearance) -> ([u8; 4], [u8; 4]) {
        if self.active {
            (
                style.active_workspace_background,
                style.active_workspace_foreground,
            )
        } else {
            (style.workspace_background, style.workspace_foreground)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Status {
    width: i32,
    mode: ToolbarMode,
    workspace_width: i32,
    tab_position: Option<(usize, usize)>,
    style: Appearance,
    slots: [i32; WIDGET_COUNT],
}

#[derive(Clone, Copy)]
enum Label<'a> {
    Title(&'a str),
    Command(&'a str),
    Error(&'a str),
}

#[derive(Clone, Copy, Default)]
struct Repaint {
    full: bool,
    label: bool,
    clock: bool,
    widgets: bool,
}

impl Status {
    fn label_start(self) -> i32 {
        PAD.saturating_add(self.workspace_width)
            .saturating_add(if self.workspace_width > 0 { PAD } else { 0 })
    }

    fn right_rail(self) -> i32 {
        if self.width.saturating_sub(self.workspace_width) < self.style.clock_min_width() {
            0
        } else {
            self.style.clock_width() + self.slots.iter().sum::<i32>()
        }
    }

    fn hovered(self, x: f64, y: f64, widgets: Widgets) -> Option<(HoverDetail, i32)> {
        if !(0.0..self.style.height as f64).contains(&y) || self.right_rail() == 0 {
            return None;
        }
        let mut start = self.width - self.right_rail();
        for (detail, width) in widgets.into_iter().zip(self.slots) {
            if let Some(detail) = detail {
                let end = start + width;
                if (start as f64..(end - GAP) as f64).contains(&x) {
                    return Some((detail, start));
                }
                start = end;
            }
        }
        None
    }

    fn label(self, title: &str) -> String {
        let rail = self.right_rail();
        let right_reserve = if rail == 0 { 0 } else { rail + PAD };
        let room = self
            .width
            .saturating_sub(self.label_start())
            .saturating_sub(right_reserve)
            .max(0) as usize
            / self.style.cell_width as usize;
        let columns = |c| crate::title_font::columns(c);
        let total: usize = title.chars().map(columns).sum();
        if total <= room {
            return title.to_owned();
        }
        let suffix = if room >= 4 { "..." } else { "" };
        let limit = room - suffix.len();
        let mut used = 0;
        let mut text = String::new();
        for c in title.chars() {
            let cells = columns(c);
            if used + cells > limit {
                break;
            }
            text.push(c);
            used += cells;
        }
        text.push_str(suffix);
        text
    }

    fn background(self) -> [u8; 4] {
        match self.mode {
            ToolbarMode::Insert => self.style.insert_background,
            ToolbarMode::Normal => self.style.normal_background,
            ToolbarMode::Command => self.style.command_background,
        }
    }

    fn foreground(self) -> [u8; 4] {
        match self.mode {
            ToolbarMode::Insert => self.style.insert_foreground,
            ToolbarMode::Normal => self.style.normal_foreground,
            ToolbarMode::Command => self.style.command_foreground,
        }
    }

    fn paint_background(self, pixels: &mut [u8], badges: &[WorkspaceIndicator]) {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&self.background());
        }
        let mut start = PAD;
        for badge in badges {
            let width = badge.width(self.style);
            if start >= self.width {
                break;
            }
            self.paint_workspace(pixels, *badge, start, width);
            start += width;
        }
    }

    #[cfg(test)]
    fn paint(self, pixels: &mut [u8], badges: &[WorkspaceIndicator], title: &str, color: &[u8; 4]) {
        self.paint_background(pixels, badges);
        self.paint_text_color(
            pixels,
            self.label_start() as usize,
            &self.label(title),
            color,
        );
    }

    fn title_start(self, label: &str) -> usize {
        let columns: usize = label.chars().map(crate::title_font::columns).sum();
        let text_width = columns as i32 * self.style.cell_width;
        let left = self.label_start();
        let rail = self.right_rail();
        let right = self.width - if rail == 0 { 0 } else { rail + PAD };
        ((self.width - text_width) / 2).clamp(left, (right - text_width).max(left)) as usize
    }

    #[cfg(test)]
    fn paint_title(self, pixels: &mut [u8], badges: &[WorkspaceIndicator], title: &str) {
        self.paint_background(pixels, badges);
        self.paint_label(pixels, Label::Title(title));
    }

    fn paint_label(self, pixels: &mut [u8], label: Label<'_>) {
        let title = match label {
            Label::Title(title) => title,
            Label::Command(command) => {
                self.paint_text(
                    pixels,
                    self.label_start() as usize,
                    &self.label(&format!(":{command}")),
                );
                return;
            }
            Label::Error(error) => {
                self.paint_text_color(
                    pixels,
                    self.label_start() as usize,
                    &self.label(error),
                    &ERROR_TEXT,
                );
                return;
            }
        };
        let label = if let Some((selected, total)) = self.tab_position {
            if title.is_empty() {
                format!("[{selected}/{total}]")
            } else {
                format!("[{selected}/{total}] {title}")
            }
        } else {
            title.to_owned()
        };
        let label = self.label(&label);
        self.paint_text_color(pixels, self.title_start(&label), &label, &self.foreground());
    }

    // The status layout is unchanged during a title, command text, clock
    // or same-width widget update. Preserve unaffected pixels and report
    // only the modified strips to the existing render-buffer damage tracker.
    fn clear_strip(
        self,
        pixels: &mut [u8],
        start: i32,
        end: i32,
    ) -> Rectangle<i32, smithay::utils::Buffer> {
        let bg = self.background();
        for row in pixels.chunks_exact_mut(self.width as usize * 4) {
            for pixel in row[start as usize * 4..end as usize * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&bg);
            }
        }
        Rectangle::new((start, 0).into(), (end - start, self.style.height).into())
    }

    fn repaint(
        self,
        pixels: &mut [u8],
        badges: &[WorkspaceIndicator],
        label: Label<'_>,
        clock: &str,
        widgets: Widgets,
        previous: Widgets,
        repaint: Repaint,
    ) -> Vec<Rectangle<i32, smithay::utils::Buffer>> {
        if repaint.full {
            self.paint_background(pixels, badges);
            self.paint_label(pixels, label);
            if self.right_rail() != 0 {
                self.paint_right_rail(pixels, clock, widgets);
            }
            return vec![Rectangle::from_size((self.width, self.style.height).into())];
        }
        let mut damage = Vec::new();
        if repaint.label {
            let end = self.width - self.right_rail();
            let start = self.label_start().min(end);
            if start < end {
                damage.push(self.clear_strip(pixels, start, end));
                self.paint_label(pixels, label);
            }
        }
        if self.right_rail() != 0 {
            if repaint.widgets {
                let mut start = self.width - self.right_rail();
                for ((detail, old), width) in widgets.into_iter().zip(previous).zip(self.slots) {
                    if let Some(detail) = detail {
                        if detail_display_changed(Some(detail), old) {
                            damage.push(self.clear_strip(pixels, start, start + width));
                            self.paint_widget(pixels, start, detail);
                        }
                    }
                    start += width;
                }
            }
            if repaint.clock {
                damage.push(self.paint_clock(pixels, clock));
            }
        }
        damage
    }

    fn paint_workspace(self, pixels: &mut [u8], badge: WorkspaceIndicator, start: i32, width: i32) {
        let end = start.saturating_add(width).min(self.width);
        let (background, foreground) = badge.colors(self.style);
        for row in pixels.chunks_exact_mut(self.width as usize * 4) {
            for pixel in row[start as usize * 4..end as usize * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&background);
            }
        }
        let number = if badge.minimized {
            format!("*{}", badge.number)
        } else {
            badge.number.to_string()
        };
        let text_width = number.len() as i32 * self.style.cell_width;
        self.paint_text_color(
            pixels,
            (start + (width - text_width).max(0) / 2) as usize,
            &number,
            &foreground,
        );
    }

    fn paint_right_rail(
        self,
        pixels: &mut [u8],
        clock: &str,
        widgets: Widgets,
    ) -> Rectangle<i32, smithay::utils::Buffer> {
        let strip = self.right_rail();
        let start = self.width - strip;
        for row in pixels.chunks_exact_mut(self.width as usize * 4) {
            for pixel in row[start as usize * 4..].chunks_exact_mut(4) {
                pixel.copy_from_slice(&self.background());
            }
        }
        self.paint_text(
            pixels,
            (self.width - self.style.clock_width()) as usize,
            clock,
        );
        let mut next = start;
        for (detail, width) in widgets.into_iter().zip(self.slots) {
            if let Some(detail) = detail {
                self.paint_widget(pixels, next, detail);
                next += width;
            }
        }
        Rectangle::new((start, 0).into(), (strip, self.style.height).into())
    }

    fn paint_widget(self, pixels: &mut [u8], start: i32, detail: HoverDetail) {
        let foreground = detail.foreground(self.style, self.foreground());
        self.paint_icon(pixels, start as usize, detail.icon(), foreground);
        if detail.value_len() != 0 {
            self.paint_text(
                pixels,
                (start + self.style.icon_size() + GAP) as usize,
                &detail.value(),
            );
        }
    }

    fn paint_clock(self, pixels: &mut [u8], clock: &str) -> Rectangle<i32, smithay::utils::Buffer> {
        let strip = self.style.clock_width();
        let start = self.width - strip;
        for row in pixels.chunks_exact_mut(self.width as usize * 4) {
            for pixel in row[start as usize * 4..].chunks_exact_mut(4) {
                pixel.copy_from_slice(&self.background());
            }
        }
        self.paint_text(pixels, start as usize, clock);
        Rectangle::new((start, 0).into(), (strip, self.style.height).into())
    }

    fn paint_icon(
        self,
        pixels: &mut [u8],
        start: usize,
        rows: &[u32; BATTERY_ICON_SIZE],
        foreground: [u8; 4],
    ) {
        let size = self.style.icon_size() as usize;
        let y0 = (self.style.height as usize - size) / 2;
        // Coverage-weighted scaling retains thin strokes (e.g. the battery
        // outline and charging bolt) at small font sizes. Only run on paint.
        let source = BATTERY_ICON_SIZE;
        let background = self.background();
        let area = source * source;
        for y in 0..size {
            let y0_src = y * source;
            let y1_src = (y + 1) * source;
            for x in 0..size {
                let x0_src = x * source;
                let x1_src = (x + 1) * source;
                let mut coverage = 0;
                for sy in y0_src / size..y1_src.div_ceil(size) {
                    let dy = y1_src.min((sy + 1) * size) - y0_src.max(sy * size);
                    for sx in x0_src / size..x1_src.div_ceil(size) {
                        if rows[sy] & (1 << sx) != 0 {
                            let dx = x1_src.min((sx + 1) * size) - x0_src.max(sx * size);
                            coverage += dx * dy;
                        }
                    }
                }
                if coverage != 0 {
                    let offset = ((y0 + y) * self.width as usize + start + x) * 4;
                    for channel in 0..4 {
                        pixels[offset + channel] = ((foreground[channel] as usize * coverage
                            + background[channel] as usize * (area - coverage)
                            + area / 2)
                            / area) as u8;
                    }
                }
            }
        }
    }

    fn paint_text(self, pixels: &mut [u8], start: usize, text: &str) {
        self.paint_text_color(pixels, start, text, &self.foreground());
    }

    fn paint_text_color(self, pixels: &mut [u8], start: usize, text: &str, color: &[u8; 4]) {
        let width = self.width as usize;
        if !text.is_ascii() {
            let mut x = start;
            for c in text.chars() {
                let columns = crate::title_font::columns(c);
                let cell = columns * self.style.cell_width as usize;
                if cell == 0 {
                    continue;
                }
                if x + cell > width {
                    break;
                }
                if c.is_ascii() {
                    self.paint_text_color(pixels, x, c.encode_utf8(&mut [0; 4]), color);
                } else {
                    crate::title_font::paint(
                        pixels,
                        width,
                        x,
                        cell,
                        self.style.height as usize,
                        self.style.font_size as usize,
                        c,
                        color,
                    );
                }
                x += cell;
            }
            return;
        }
        if let Some(font) = crate::toolbar_font::current() {
            font.paint(pixels, width, start, text, color);
            return;
        }
        let size = self.style.font_size as usize;
        let y0 = (self.style.height as usize - size) / 2;
        for (column, c) in text.chars().enumerate() {
            let x0 = start + column * size;
            if x0 + size > width {
                break;
            }
            if let Some(glyph) = BASIC_FONTS.get(c) {
                for y in 0..size {
                    let bits = glyph[y * 8 / size];
                    for x in 0..size {
                        if bits & (1 << (x * 8 / size)) != 0 {
                            let offset = ((y0 + y) * width + x0 + x) * 4;
                            pixels[offset..offset + 4].copy_from_slice(color);
                        }
                    }
                }
            }
        }
    }
}

struct HoverPopup {
    detail: HoverDetail,
    width: i32,
    output_width: i32,
    buffer: MemoryRenderBuffer,
}

const POPUP_BG: [u8; 4] = [0x11, 0x18, 0x27, 0xff];

#[derive(Default)]
pub(crate) struct Toolbar {
    status: Option<Status>,
    workspaces: Vec<WorkspaceIndicator>,
    title: String,
    command: Option<String>,
    command_error: Option<&'static str>,
    buffer: Option<MemoryRenderBuffer>,
    clock: Option<(u64, String)>,
    popup: Option<HoverPopup>,
    widgets: Widgets,
    clock_deadline: Option<Instant>,
}

impl Toolbar {
    pub(crate) fn clock_deadline(&self) -> Option<Instant> {
        self.clock_deadline
    }

    fn refresh_clock(&mut self, width: i32, style: Appearance) -> bool {
        if width < style.clock_min_width() {
            self.clock_deadline = None;
            return self.clock.take().is_some();
        }
        let now = Instant::now();
        let epoch = SystemTime::now().duration_since(UNIX_EPOCH);
        let Ok(epoch) = epoch else {
            self.clock_deadline = Some(now + MINUTE);
            return self.clock.take().is_some();
        };
        self.clock_deadline = Some(now + (MINUTE - minute_remainder(epoch)));
        let minute = epoch.as_secs() / MINUTE.as_secs();
        if self
            .clock
            .as_ref()
            .is_some_and(|(previous, _)| *previous == minute)
        {
            return false;
        }
        self.clock = Some((minute, local_clock(epoch.as_secs())));
        true
    }

    pub(crate) fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        width: i32,
        output_height: i32,
        state: &ViWm,
        output: &smithay::output::Output,
    ) -> Result<[Option<MemoryRenderBufferRenderElement<GlesRenderer>>; 2], GlesError> {
        let workspace = state.workspace_for_output(output);
        if workspace.is_none()
            || !state.show_toolbar_on(output)
            || width <= 0
            || height(output_height) == 0
        {
            self.clock_deadline = None;
            self.popup = None;
            return Ok([None, None]);
        }
        let workspace = workspace.unwrap();
        let active = state.active_output() == Some(output);
        let command = if active {
            state.modal_sequence.command()
        } else {
            None
        };
        let command_error = if active { state.command_error } else { None };
        let style = appearance::current();
        // Each output lists only its own workspaces, ordered by global number.
        // Reuse the cached badge vector; do not allocate on ordinary frames.
        // Only the keyboard-active output owns the highlighted workspace.
        let active_number = active.then(|| workspace.tab().number);
        let workspace_badges = || {
            workspace
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, page)| page.selected)
                .map(|(index, page)| WorkspaceIndicator {
                    number: page.number,
                    active: Some(page.number) == active_number,
                    minimized: workspace.tabs[workspace.workspace_range(index)]
                        .iter()
                        .any(|tab| tab.minimized.is_some()),
                })
        };
        let badges_changed = self.workspaces.len()
            != workspace.tabs.iter().filter(|page| page.selected).count()
            || workspace_badges().any(|badge| {
                self.workspaces
                    .binary_search_by_key(&badge.number, |b| b.number)
                    .ok()
                    .is_none_or(|index| self.workspaces[index] != badge)
            });
        if badges_changed {
            self.workspaces.clear();
            self.workspaces.extend(workspace_badges());
            self.workspaces.sort_unstable_by_key(|b| b.number);
        }
        let workspace_width = self.workspaces.iter().fold(0i32, |width, badge| {
            width.saturating_add(badge.width(style))
        });
        let content_width = width.saturating_sub(workspace_width);
        let widgets = visible_widgets(
            style,
            content_width,
            state.resources,
            state.volume,
            state.bluetooth,
            state.network,
            state.battery,
        );
        let widgets_changed = widget_display_changed(widgets, self.widgets);
        let status = Status {
            width,
            mode: ToolbarMode::current(state.input_mode, command),
            workspace_width,
            tab_position: workspace.tab_position(),
            style,
            slots: widgets.map(|detail| detail.map_or(0, |detail| style.widget_width(detail))),
        };
        let clock_changed = self.refresh_clock(content_width, style);
        let pointer = state.seat.get_pointer().and_then(|pointer| {
            crate::output::local_pointer(
                state.space.output_geometry(output)?,
                pointer.current_location(),
            )
        });
        // Commands and errors always take precedence over contextual help.
        let hover_detail = if command.is_none() && command_error.is_none() {
            pointer.and_then(|position| status.hovered(position.x, position.y, widgets))
        } else {
            None
        };
        let area = Rectangle::from_size((width, style.height).into());
        let buffer = self.buffer.get_or_insert_with(|| {
            MemoryRenderBuffer::new(
                Fourcc::Abgr8888,
                area.size,
                1,
                Transform::Normal,
                Some(vec![area]),
            )
        });
        let repaint = Repaint {
            full: badges_changed || Some(status) != self.status,
            label: self.command.as_deref() != command
                || self.command_error != command_error
                || (command.is_none()
                    && command_error.is_none()
                    && self.title != workspace.focused_title),
            clock: clock_changed,
            widgets: widgets_changed,
        };
        if repaint.full || repaint.label || repaint.clock || repaint.widgets {
            let mut context = buffer.render();
            if self.status.is_some_and(|old| old.width != width) {
                context.resize(area.size);
                context.update_opaque_regions(Some(vec![area]));
            }
            let label = if let Some(command) = command {
                Label::Command(command)
            } else if let Some(error) = command_error {
                Label::Error(error)
            } else {
                Label::Title(&workspace.focused_title)
            };
            let clock = self.clock.as_ref().map_or("", |(_, clock)| clock.as_str());
            context
                .draw::<_, std::convert::Infallible>(|pixels| {
                    Ok(status.repaint(
                        pixels,
                        &self.workspaces,
                        label,
                        clock,
                        widgets,
                        self.widgets,
                        repaint,
                    ))
                })
                .unwrap();
            self.status = Some(status);
            self.title.clone_from(&workspace.focused_title);
            self.command = command.map(str::to_owned);
            self.command_error = command_error;
        }
        self.widgets = widgets;
        let bar = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (0.0, 0.0),
            buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        )?;
        let mut tooltip = None;
        if let Some((detail, anchor)) = hover_detail.filter(|_| output_height >= style.height * 2) {
            // Only allocate/repaint a tiny overlay while the pointer is over a
            // widget. Its position is anchored to the widget, not the pointer.
            // It never changes client geometry or steals pointer/keyboard focus.
            if !self
                .popup
                .as_ref()
                .is_some_and(|popup| popup.detail == detail && popup.output_width == width)
            {
                let label = detail.label();
                let popup_width = (2 * PAD + label.len() as i32 * style.cell_width).min(width);
                let area = Rectangle::from_size((popup_width, style.height).into());
                let mut buffer = MemoryRenderBuffer::new(
                    Fourcc::Abgr8888,
                    area.size,
                    1,
                    Transform::Normal,
                    Some(vec![area]),
                );
                buffer
                    .render()
                    .draw::<_, std::convert::Infallible>(|pixels| {
                        for pixel in pixels.chunks_exact_mut(4) {
                            pixel.copy_from_slice(&POPUP_BG);
                        }
                        Status {
                            width: popup_width,
                            ..status
                        }
                        .paint_text_color(pixels, 8, &label, &TEXT);
                        Ok(vec![area])
                    })
                    .unwrap();
                self.popup = Some(HoverPopup {
                    detail,
                    width: popup_width,
                    output_width: width,
                    buffer,
                });
            }
            let popup = self.popup.as_ref().unwrap();
            let x = anchor.clamp(0, width - popup.width);
            let element = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (x as f64, style.height as f64),
                &popup.buffer,
                None,
                None,
                None,
                Kind::Unspecified,
            )?;
            tooltip = Some(element);
        } else {
            self.popup = None;
        }
        Ok([Some(bar), tooltip])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DEFAULT: Appearance = Appearance::DEFAULT;
    const CLOCK: &str = "2026-12-21 23:59";

    fn make_status(width: i32, style: Appearance, widgets: Widgets) -> Status {
        Status {
            width,
            mode: ToolbarMode::Insert,
            workspace_width: 0,
            tab_position: None,
            style,
            slots: widgets.map(|detail| detail.map_or(0, |detail| style.widget_width(detail))),
        }
    }

    fn pixels(status: Status, widgets: Widgets) -> Vec<u8> {
        let mut pixels = vec![0; (status.width * status.style.height * 4) as usize];
        status.paint(&mut pixels, &[], "example", &status.foreground());
        if status.right_rail() > 0 {
            status.paint_right_rail(&mut pixels, CLOCK, widgets);
        }
        pixels
    }

    fn battery(percent: &str, state: &str) -> HoverDetail {
        HoverDetail::Battery(Battery::parse("Battery", "System", "1", percent, state).unwrap())
    }

    fn changed_only_in(before: &[u8], after: &[u8], width: i32, start: i32, end: i32) {
        assert_ne!(before, after);
        for (a, b) in before
            .chunks_exact(width as usize * 4)
            .zip(after.chunks_exact(width as usize * 4))
        {
            assert_eq!(&a[..start as usize * 4], &b[..start as usize * 4]);
            assert_eq!(&a[end as usize * 4..], &b[end as usize * 4..]);
        }
    }

    #[test]
    fn workspace_badges_highlight_the_visible_workspace_and_keep_labels_separate() {
        let style = Appearance {
            workspace_background: [1, 2, 3, 255],
            workspace_foreground: [4, 5, 6, 255],
            active_workspace_background: [7, 8, 9, 255],
            active_workspace_foreground: [10, 11, 12, 255],
            ..DEFAULT
        };
        let badges = [
            WorkspaceIndicator {
                number: 2,
                active: false,
                minimized: false,
            },
            WorkspaceIndicator {
                number: 12,
                active: true,
                minimized: false,
            },
        ];
        let status = Status {
            workspace_width: 48,
            ..make_status(440, style, [None; WIDGET_COUNT])
        };
        assert_eq!(status.label_start(), 64);
        let mut rendered = vec![0; 440 * 24 * 4];
        status.paint(&mut rendered, &badges, "title", &status.foreground());
        let before = rendered.clone();
        let switched = [
            WorkspaceIndicator {
                number: 2,
                active: true,
                minimized: false,
            },
            WorkspaceIndicator {
                number: 12,
                active: false,
                minimized: false,
            },
        ];
        status.paint(&mut rendered, &switched, "title", &status.foreground());
        changed_only_in(&before, &rendered, 440, PAD, PAD + 48);
        for (index, badge) in badges.iter().enumerate() {
            let (bg, fg) = badge.colors(style);
            let start = PAD as usize + index * 24;
            assert_eq!(&before[start * 4..start * 4 + 4], &bg);
            assert!(before
                .chunks_exact(440 * 4)
                .any(|row| row[start * 4..(start + 24) * 4]
                    .chunks_exact(4)
                    .any(|p| p == fg)));
        }
        assert_eq!(&before[..4], &style.insert_background);
        assert_eq!(status.label("title"), "title");
    }

    #[test]
    fn minimized_workspace_badge_prefixes_a_star_and_reserves_its_width() {
        let status = make_status(440, DEFAULT, [None; WIDGET_COUNT]);
        let badge = WorkspaceIndicator {
            number: 1,
            active: true,
            minimized: true,
        };
        let normal = WorkspaceIndicator {
            minimized: false,
            ..badge
        };
        let mut actual = vec![0; 440 * 24 * 4];
        let mut expected = actual.clone();
        let width = badge.width(DEFAULT);
        status.paint_workspace(&mut actual, badge, PAD, width);
        let (bg, fg) = badge.colors(DEFAULT);
        for row in expected.chunks_exact_mut(440 * 4) {
            for pixel in row[PAD as usize * 4..(PAD + width) as usize * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&bg);
            }
        }
        status.paint_text_color(
            &mut expected,
            (PAD + (width - 2 * DEFAULT.cell_width) / 2) as usize,
            "*1",
            &fg,
        );
        assert_eq!(actual, expected);
        status.paint_workspace(&mut expected, normal, PAD, width);
        assert_ne!(actual, expected);
        let wide = Appearance {
            cell_width: 24,
            ..DEFAULT
        };
        assert!(badge.width(wide) > normal.width(wide));
    }

    #[test]
    fn tab_prefix_displays_the_page_index_only_for_multi_tab_workspaces() {
        let tiled = make_status(440, DEFAULT, [None; WIDGET_COUNT]);
        let first = Status {
            tab_position: Some((1, 2)),
            ..tiled
        };
        let second = Status {
            tab_position: Some((2, 2)),
            ..tiled
        };
        let render = |status: Status, title: &str, expected: &str| {
            let mut actual = vec![0; 440 * 24 * 4];
            let mut reference = actual.clone();
            status.paint_title(&mut actual, &[], title);
            status.paint_background(&mut reference, &[]);
            status.paint_text_color(
                &mut reference,
                status.title_start(expected),
                expected,
                &status.foreground(),
            );
            assert_eq!(actual, reference);
            actual
        };
        let plain = render(tiled, "wev", "wev");
        let a = render(first, "wev", "[1/2] wev");
        let b = render(second, "wev", "[2/2] wev");
        assert_ne!(plain, a);
        assert_ne!(a, b);
        render(first, "", "[1/2]");
        let mut a = vec![0; 440 * 24 * 4];
        let mut b = a.clone();
        tiled.paint(&mut a, &[], ":q", &TEXT);
        first.paint(&mut b, &[], ":q", &TEXT);
        assert_eq!(a, b);
    }

    #[test]
    fn workspace_badges_reserve_title_and_clock_space_and_clip_on_narrow_outputs() {
        let badges = [WorkspaceIndicator {
            number: 12,
            active: true,
            minimized: false,
        }];
        let status = Status {
            workspace_width: 24,
            ..make_status(256, DEFAULT, [None; WIDGET_COUNT])
        };
        assert_eq!(status.right_rail(), 0);
        let narrow = Status { width: 7, ..status };
        let mut rendered = vec![0; 7 * 24 * 4];
        narrow.paint(&mut rendered, &badges, "title", &TEXT);
        assert_eq!(narrow.label("title"), "");
        let wide_font = Appearance {
            cell_width: 24,
            ..DEFAULT
        };
        assert_eq!(badges[0].width(wide_font), 52);
        assert_eq!(height(24), 0);
        assert_eq!(height(25), 24);
    }

    #[test]
    fn partial_repaints_match_full_raster_and_preserve_unaffected_strips() {
        let badges = [
            WorkspaceIndicator {
                number: 1,
                active: true,
                minimized: false,
            },
            WorkspaceIndicator {
                number: 2,
                active: false,
                minimized: true,
            },
        ];
        let mut widgets = [
            Some(HoverDetail::Memory(25, None)),
            Some(HoverDetail::Load(123, None)),
            Some(HoverDetail::Temperature(45)),
            Some(HoverDetail::Volume(Volume::from_pulse(32768, false, false))),
            Some(HoverDetail::Bluetooth(Bluetooth::Unblocked)),
            Some(HoverDetail::Network(Network::Wifi)),
            Some(battery("80", "Charging")),
        ];
        let full = Repaint {
            full: true,
            ..Repaint::default()
        };
        for width in [1920, 900] {
            for mode in [
                ToolbarMode::Insert,
                ToolbarMode::Normal,
                ToolbarMode::Command,
            ] {
                let status = Status {
                    mode,
                    workspace_width: badges.iter().map(|badge| badge.width(DEFAULT)).sum(),
                    tab_position: Some((1, 2)),
                    ..make_status(width, DEFAULT, widgets)
                };
                let first = if mode == ToolbarMode::Command {
                    Label::Command("sp")
                } else {
                    Label::Title("Initial long title 日本語")
                };
                let mut actual = vec![0; (width * DEFAULT.height * 4) as usize];
                status.repaint(&mut actual, &badges, first, CLOCK, widgets, widgets, full);
                for label in [
                    Label::Title("New title"),
                    Label::Title(""),
                    Label::Command("q"),
                    Label::Error("Unknown command"),
                ] {
                    let before = actual.clone();
                    let damage = status.repaint(
                        &mut actual,
                        &badges,
                        label,
                        CLOCK,
                        widgets,
                        widgets,
                        Repaint {
                            label: true,
                            ..Repaint::default()
                        },
                    );
                    let start = status.label_start();
                    let end = width - status.right_rail();
                    assert_eq!(
                        damage,
                        vec![Rectangle::new(
                            (start, 0).into(),
                            (end - start, DEFAULT.height).into()
                        )]
                    );
                    if before != actual {
                        changed_only_in(&before, &actual, width, start, end);
                    }
                    let mut expected = vec![0; actual.len()];
                    status.repaint(&mut expected, &badges, label, CLOCK, widgets, widgets, full);
                    assert_eq!(actual, expected);
                }
                let label = Label::Error("Unknown command");
                let old = widgets;
                widgets[0] = Some(HoverDetail::Memory(26, None));
                widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(32768, true, true)));
                widgets[6] = Some(battery("81", "Charging"));
                let before = actual.clone();
                let damage = status.repaint(
                    &mut actual,
                    &badges,
                    label,
                    "2026-12-22 00:00",
                    widgets,
                    old,
                    Repaint {
                        widgets: true,
                        clock: true,
                        ..Repaint::default()
                    },
                );
                let rail_start = width - status.right_rail();
                let mut expected_damage = vec![];
                let mut start = rail_start;
                for (index, slot) in status.slots.into_iter().enumerate() {
                    if detail_display_changed(widgets[index], old[index]) {
                        expected_damage.push(Rectangle::new(
                            (start, 0).into(),
                            (slot, DEFAULT.height).into(),
                        ));
                    }
                    start += slot;
                }
                expected_damage.push(Rectangle::new(
                    (width - DEFAULT.clock_width(), 0).into(),
                    (DEFAULT.clock_width(), DEFAULT.height).into(),
                ));
                assert_eq!(damage, expected_damage);
                let mut expected = vec![0; actual.len()];
                status.repaint(
                    &mut expected,
                    &badges,
                    label,
                    "2026-12-22 00:00",
                    widgets,
                    old,
                    full,
                );
                assert_eq!(actual, expected);
                for y in 0..DEFAULT.height {
                    for x in 0..width {
                        if !damage
                            .iter()
                            .any(|rect| (rect.loc.x..rect.loc.x + rect.size.w).contains(&x))
                        {
                            let offset = ((width * y + x) * 4) as usize;
                            assert_eq!(actual[offset..offset + 4], before[offset..offset + 4]);
                        }
                    }
                }
                widgets = old;
            }
        }
    }

    #[test]
    fn label_update_with_no_remaining_room_has_no_damage() {
        let badge = WorkspaceIndicator {
            number: 1,
            active: true,
            minimized: false,
        };
        let status = Status {
            workspace_width: badge.width(DEFAULT),
            ..make_status(16, DEFAULT, [None; WIDGET_COUNT])
        };
        let mut pixels = vec![0; (status.width * DEFAULT.height * 4) as usize];
        status.repaint(
            &mut pixels,
            &[badge],
            Label::Title("old"),
            "",
            [None; WIDGET_COUNT],
            [None; WIDGET_COUNT],
            Repaint {
                full: true,
                ..Repaint::default()
            },
        );
        let before = pixels.clone();
        assert!(status
            .repaint(
                &mut pixels,
                &[badge],
                Label::Title("new"),
                "",
                [None; WIDGET_COUNT],
                [None; WIDGET_COUNT],
                Repaint {
                    label: true,
                    ..Repaint::default()
                }
            )
            .is_empty());
        assert_eq!(pixels, before);
    }

    #[test]
    #[ignore = "manual CPU microbenchmark; run with cargo test --release toolbar_repaint_benchmark -- --ignored --nocapture"]
    fn toolbar_repaint_benchmark() {
        use std::hint::black_box;
        let widgets = [
            Some(HoverDetail::Memory(25, None)),
            Some(HoverDetail::Load(123, None)),
            Some(HoverDetail::Temperature(45)),
            Some(HoverDetail::Volume(Volume::from_pulse(32768, false, false))),
            Some(HoverDetail::Bluetooth(Bluetooth::Unblocked)),
            Some(HoverDetail::Network(Network::Wifi)),
            Some(battery("80", "Charging")),
        ];
        let badges = [WorkspaceIndicator {
            number: 1,
            active: true,
            minimized: false,
        }];
        let status = Status {
            workspace_width: badges[0].width(DEFAULT),
            ..make_status(1366, DEFAULT, widgets)
        };
        let full = Repaint {
            full: true,
            ..Repaint::default()
        };
        let mut altered = widgets;
        altered[0] = Some(HoverDetail::Memory(26, None));
        let iterations = 5000;
        for (name, flags, change_widget) in [
            ("full-title", full, false),
            (
                "partial-title",
                Repaint {
                    label: true,
                    ..Repaint::default()
                },
                false,
            ),
            ("full-rail", full, true),
            (
                "partial-widget",
                Repaint {
                    widgets: true,
                    ..Repaint::default()
                },
                true,
            ),
        ] {
            let mut pixels = vec![0; (status.width * DEFAULT.height * 4) as usize];
            status.repaint(
                &mut pixels,
                &badges,
                Label::Title("First window"),
                CLOCK,
                widgets,
                widgets,
                full,
            );
            let start = Instant::now();
            let mut touched = 0;
            for index in 0..iterations {
                let (value, old) = if change_widget && index % 2 == 0 {
                    (altered, widgets)
                } else if change_widget {
                    (widgets, altered)
                } else {
                    (widgets, widgets)
                };
                let title = if !change_widget && index % 2 == 0 {
                    "Second window"
                } else {
                    "First window"
                };
                // The pre-optimization widget-only path repainted the
                // whole rail, not the whole toolbar.
                let damage = if name == "full-rail" {
                    black_box(vec![status.paint_right_rail(
                        black_box(&mut pixels),
                        CLOCK,
                        value,
                    )])
                } else {
                    black_box(status.repaint(
                        black_box(&mut pixels),
                        &badges,
                        Label::Title(title),
                        CLOCK,
                        value,
                        old,
                        flags,
                    ))
                };
                touched += damage
                    .iter()
                    .map(|rect| rect.size.w * rect.size.h)
                    .sum::<i32>() as u64;
            }
            println!(
                "{name}: {} ns/update, {} damaged pixels/update",
                start.elapsed().as_nanos() / iterations,
                touched / iterations as u64
            );
            black_box(pixels);
        }
    }

    #[test]
    fn minute_boundary_is_aligned_to_wall_time() {
        assert_eq!(minute_remainder(Duration::from_secs(120)), Duration::ZERO);
        assert_eq!(
            minute_remainder(Duration::from_millis(119_750)),
            Duration::from_millis(59_750)
        );
    }

    #[test]
    fn the_clock_updates_only_the_reserved_right_rail() {
        let widgets = [None; WIDGET_COUNT];
        let status = make_status(256, DEFAULT, widgets);
        let mut pixels = vec![0; 256 * 24 * 4];
        status.paint(
            &mut pixels,
            &[],
            "long title that should not overwrite the clock",
            &TEXT,
        );
        let before = pixels.clone();
        let damage = status.paint_right_rail(&mut pixels, CLOCK, widgets);
        assert_eq!(damage.loc.x, 120);
        assert_eq!(damage.size.w, 136);
        changed_only_in(&before, &pixels, 256, 120, 256);
    }

    #[test]
    fn minute_change_only_damages_combined_date_time_strip() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[6] = Some(battery("90", "Charging"));
        let status = make_status(440, DEFAULT, widgets);
        let mut pixels = pixels(status, widgets);
        let before = pixels.clone();
        let damage = status.paint_clock(&mut pixels, "2026-12-22 00:00");
        assert_eq!(damage.loc.x, 304);
        assert_eq!(damage.size.w, 136);
        changed_only_in(&before, &pixels, 440, 304, 440);
    }

    #[test]
    fn battery_is_drawn_left_of_date_and_clock() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[6] = Some(battery("100", "Charging"));
        let status = make_status(440, DEFAULT, widgets);
        let before = pixels(status, widgets);
        widgets[6] = Some(battery("100", "Discharging"));
        let after = pixels(status, widgets);
        let start = 440 - 136 - (8 + 3 + 32 + 3);
        assert_eq!(status.right_rail(), 182);
        changed_only_in(&before, &after, 440, start, start + 8);
        assert!((8..16).any(|y| (start + 11..start + 43).any(|x| {
            let offset = ((440 * y + x) * 4) as usize;
            after[offset..offset + 4] == TEXT
        })));
    }

    #[test]
    fn external_power_shows_lightning_without_mislabeling_actual_charge_status() {
        let battery = Battery::parse("Battery", "System", "1", "80", "Not charging").unwrap();
        let plugged = HoverDetail::Battery(battery.with_external_power(true));
        let unplugged = HoverDetail::Battery(battery);
        assert_eq!(plugged.icon(), &BATTERY_CHARGING);
        assert_eq!(unplugged.icon(), &BATTERY_OUTLINE);
        assert_eq!(
            plugged.label(),
            "Battery 80% (not charging, external power)"
        );
        assert_eq!(unplugged.label(), "Battery 80% (not charging)");
        let mut widgets = [None; WIDGET_COUNT];
        widgets[6] = Some(unplugged);
        let status = make_status(440, DEFAULT, widgets);
        let before = pixels(status, widgets);
        widgets[6] = Some(plugged);
        let after = pixels(status, widgets);
        let start = status.width - status.right_rail();
        changed_only_in(
            &before,
            &after,
            status.width,
            start,
            start + DEFAULT.icon_size(),
        );
    }

    #[test]
    fn font_size_scales_every_icon_and_keeps_charge_states_distinct() {
        for font_size in [8, 12, 20, 32] {
            let style = Appearance {
                font_size,
                cell_width: font_size,
                height: 64,
                ..DEFAULT
            };
            let status = make_status(100, style, [None; WIDGET_COUNT]);
            for icon in [
                &BATTERY_OUTLINE,
                &BATTERY_CHARGING,
                &NETWORK_WIFI,
                &NETWORK_WIRED,
                &NETWORK_OFFLINE,
                &VOLUME_HIGH,
                &VOLUME_OFF,
                &HEADPHONES,
                &HEADPHONES_OFF,
                &BLUETOOTH_ON,
                &BLUETOOTH_OFF,
                &RESOURCE_MEMORY,
                &RESOURCE_LOAD,
                &RESOURCE_TEMPERATURE,
            ] {
                let mut rendered = vec![0; 100 * 64 * 4];
                status.paint(&mut rendered, &[], "", &TEXT);
                let before = rendered.clone();
                status.paint_icon(&mut rendered, 8, icon, TEXT);
                changed_only_in(&before, &rendered, 100, 8, 8 + font_size);
                for (y, row) in rendered.chunks_exact(100 * 4).enumerate() {
                    if y < ((64 - font_size) / 2) as usize || y >= ((64 + font_size) / 2) as usize {
                        assert_eq!(row, &before[y * 400..(y + 1) * 400]);
                    }
                }
            }
            let mut charging = vec![0; 100 * 64 * 4];
            let mut outline = charging.clone();
            status.paint_icon(&mut charging, 8, &BATTERY_CHARGING, TEXT);
            status.paint_icon(&mut outline, 8, &BATTERY_OUTLINE, TEXT);
            assert_ne!(charging, outline);
        }
    }

    #[test]
    fn network_icons_use_one_compact_strip_without_disturbing_battery_or_clock() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[5] = Some(HoverDetail::Network(Network::Wifi));
        widgets[6] = Some(battery("80", "Charging"));
        let status = make_status(464, DEFAULT, widgets);
        assert_eq!(status.slots[5], 11);
        let wifi = pixels(status, widgets);
        widgets[5] = Some(HoverDetail::Network(Network::Wired));
        let wired = pixels(status, widgets);
        widgets[5] = Some(HoverDetail::Network(Network::Offline));
        let offline = pixels(status, widgets);
        let start = 464 - status.right_rail();
        changed_only_in(&wifi, &wired, 464, start, start + 8);
        changed_only_in(&wired, &offline, 464, start, start + 8);
        widgets[5] = None;
        let without = make_status(464, DEFAULT, widgets);
        assert_eq!(status.right_rail() - without.right_rail(), 11);
    }

    #[test]
    fn volume_route_and_mute_change_only_icon_pixels_and_missing_audio_releases_space() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(32768, false, false)));
        widgets[5] = Some(HoverDetail::Network(Network::Wifi));
        widgets[6] = Some(battery("80", "Charging"));
        let status = make_status(536, DEFAULT, widgets);
        let start = 536 - status.right_rail();
        let mut rendered: Vec<Vec<u8>> = Vec::new();
        for (bluetooth, muted, icon) in [
            (false, false, &VOLUME_HIGH),
            (false, true, &VOLUME_OFF),
            (true, false, &HEADPHONES),
            (true, true, &HEADPHONES_OFF),
        ] {
            let detail = HoverDetail::Volume(Volume::from_pulse(32768, muted, bluetooth));
            assert_eq!(detail.icon(), icon);
            widgets[3] = Some(detail);
            let next = pixels(status, widgets);
            for previous in &rendered {
                changed_only_in(previous, &next, 536, start, start + 8);
            }
            rendered.push(next);
        }
        assert_eq!(
            HoverDetail::Volume(Volume::from_pulse(0, false, true)).icon(),
            &HEADPHONES
        );
        assert_eq!(
            widgets[3].unwrap().label(),
            "Bluetooth output volume 50% (muted)"
        );
        widgets[3] = None;
        let without = make_status(536, DEFAULT, widgets);
        assert_eq!(status.right_rail() - without.right_rail(), 38);
    }

    #[test]
    fn bluetooth_radio_icons_change_only_their_pixels_and_absence_releases_space() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(32768, false, false)));
        widgets[4] = Some(HoverDetail::Bluetooth(Bluetooth::Unblocked));
        widgets[5] = Some(HoverDetail::Network(Network::Wifi));
        widgets[6] = Some(battery("80", "Charging"));
        let status = make_status(560, DEFAULT, widgets);
        let before = pixels(status, widgets);
        widgets[4] = Some(HoverDetail::Bluetooth(Bluetooth::Blocked));
        let after = pixels(status, widgets);
        let start = 560 - status.right_rail() + status.slots[3];
        changed_only_in(&before, &after, 560, start, start + 8);
        widgets[4] = None;
        let without = make_status(560, DEFAULT, widgets);
        assert_eq!(status.right_rail() - without.right_rail(), 11);
    }

    #[test]
    fn resource_fields_fit_independently_and_updates_preserve_other_widgets() {
        let all = Resources {
            memory_percent: Some(25),
            load_hundredths: Some(123),
            temperature_c: Some(45),
            ..Resources::default()
        };
        let fit = |width| visible_widgets(DEFAULT, width, all, None, None, None, None);
        assert!(fit(256).iter().all(Option::is_none));
        let partial = fit(364);
        assert!(partial[0].is_some() && partial[1].is_some() && partial[2].is_none());
        let mut widgets = fit(704);
        widgets[6] = Some(battery("80", "Charging"));
        let status = make_status(704, DEFAULT, widgets);
        let before = pixels(status, widgets);
        widgets[0] = Some(HoverDetail::Memory(26, None));
        let after = pixels(status, widgets);
        let start = 704 - status.right_rail();
        changed_only_in(&before, &after, 704, start, start + status.slots[0]);
    }

    #[test]
    fn hover_uses_actual_visible_rail_and_existing_sample_details() {
        let resources = Resources {
            memory_percent: Some(25),
            memory_mib: Some((2048, 8192)),
            load_hundredths: Some(123),
            load_5_15: Some((234, 345)),
            temperature_c: None,
        };
        let widgets = visible_widgets(
            DEFAULT,
            776,
            resources,
            Some(Volume::from_pulse(32768, true, false)),
            Some(Bluetooth::Blocked),
            Some(Network::Wifi),
            Battery::parse("Battery", "System", "1", "80", "Charging"),
        );
        let status = make_status(776, DEFAULT, widgets);
        let mut start = 776 - status.right_rail();
        assert_eq!(status.hovered(start as f64 - 0.1, 12.0, widgets), None);
        for (detail, width) in widgets.into_iter().zip(status.slots) {
            if let Some(detail) = detail {
                assert_eq!(
                    status.hovered(start as f64, 12.0, widgets),
                    Some((detail, start))
                );
                assert_eq!(
                    status.hovered((start + width - 1) as f64, 12.0, widgets),
                    None
                );
                start += width;
            }
        }
        assert_eq!(start, 640);
        assert_eq!(status.hovered(640.0, 12.0, widgets), None);
        assert_eq!(status.hovered(550.0, 24.0, widgets), None);
        assert_eq!(widgets[0].unwrap().label(), "RAM 2048/8192 MiB (25%)");
        assert_eq!(
            widgets[1].unwrap().label(),
            "Load 1/5/15m: 1.23 / 2.34 / 3.45"
        );
        assert_eq!(widgets[3].unwrap().label(), "Output volume 50% (muted)");
        let mut changed = widgets;
        changed[0] = Some(HoverDetail::Memory(25, Some((2049, 8192))));
        assert!(!widget_display_changed(changed, widgets));
        assert_ne!(changed[0], widgets[0]);
    }

    #[test]
    fn titles_are_single_line_and_truncated_after_the_workspace_number() {
        assert_eq!(display_title("  shell\n\t日\u{001b}a  "), "shell  日 a");
        let status = make_status(208, DEFAULT, [None; WIDGET_COUNT]);
        assert_eq!(status.label("wev"), "wev");
        assert_eq!(status.label("Long title forever"), "Long title forever");
        assert_eq!(display_title(&"x".repeat(520)).len(), 515);
        assert_eq!(display_title("日本語 😀"), "日本語 😀");
        assert_eq!(
            status.label("日😀".repeat(40).as_str()).chars().last(),
            Some('.')
        );
        let wide = make_status(800, DEFAULT, [None; WIDGET_COUNT]);
        assert_eq!(wide.title_start("TITLE"), (800 - 5 * 8) / 2);
        assert_eq!(wide.title_start("日😀"), (800 - 4 * 8) / 2);
        let constrained = Status {
            workspace_width: 480,
            ..wide
        };
        assert!(constrained.title_start("TITLE") >= constrained.label_start() as usize);
    }

    #[test]
    fn widget_widths_follow_text_and_leave_three_blank_pixels() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[0] = Some(HoverDetail::Memory(9, None));
        widgets[1] = Some(HoverDetail::Load(99999, None));
        widgets[2] = Some(HoverDetail::Temperature(-50));
        widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(
            u32::MAX,
            false,
            false,
        )));
        widgets[4] = Some(HoverDetail::Bluetooth(Bluetooth::Blocked));
        widgets[5] = Some(HoverDetail::Network(Network::Wifi));
        widgets[6] = Some(battery("100", "Charging"));
        let status = make_status(900, DEFAULT, widgets);
        let rendered = pixels(status, widgets);
        let mut start = 900 - status.right_rail();
        for (detail, width) in widgets.into_iter().zip(status.slots) {
            let detail = detail.unwrap();
            assert_eq!(detail.value().len() as i32, detail.value_len());
            assert_eq!(width, DEFAULT.widget_width(detail));
            assert!((0..24).all(|y| (start + width - 3..start + width).all(|x| {
                let offset = ((900 * y + x) * 4) as usize;
                rendered[offset..offset + 4] == DEFAULT.insert_background
            })));
            start += width;
        }
        assert_eq!(start, 900 - DEFAULT.clock_width());
        assert_eq!(
            DEFAULT.widget_width(HoverDetail::Memory(10, None)),
            status.slots[0] + 8
        );
    }

    #[test]
    fn command_has_its_own_mode_and_background_from_either_origin() {
        for input in [InputMode::Insert, InputMode::Normal] {
            assert_eq!(ToolbarMode::current(input, Some("")), ToolbarMode::Command);
            assert_eq!(ToolbarMode::current(input, Some("q")), ToolbarMode::Command);
            assert_ne!(ToolbarMode::current(input, None), ToolbarMode::Command);
        }
        let status = Status {
            mode: ToolbarMode::Command,
            ..make_status(400, DEFAULT, [None; WIDGET_COUNT])
        };
        assert_eq!(
            pixels(status, [None; WIDGET_COUNT])[..4],
            DEFAULT.command_background
        );
    }

    #[test]
    fn resource_icons_use_threshold_foregrounds_and_all_text_uses_mode_foreground() {
        let style = Appearance {
            insert_foreground: [255, 220, 120, 255],
            normal_foreground: [150, 210, 255, 255],
            command_foreground: [200, 160, 230, 255],
            cpu_count: 4,
            ..DEFAULT
        };
        let widgets = [
            Some(HoverDetail::Memory(60, None)),
            Some(HoverDetail::Load(600, None)),
            Some(HoverDetail::Temperature(59)),
            Some(HoverDetail::Volume(Volume::from_pulse(32000, false, false))),
            Some(HoverDetail::Bluetooth(Bluetooth::Unblocked)),
            Some(HoverDetail::Network(Network::Wifi)),
            Some(battery("80", "Charging")),
        ];
        for (mode, fg) in [
            (ToolbarMode::Insert, style.insert_foreground),
            (ToolbarMode::Normal, style.normal_foreground),
            (ToolbarMode::Command, style.command_foreground),
        ] {
            let status = Status {
                mode,
                ..make_status(900, style, widgets)
            };
            let rendered = pixels(status, widgets);
            let mut start = status.width - status.right_rail();
            for (detail, width) in widgets.into_iter().zip(status.slots) {
                let detail = detail.unwrap();
                let expected = detail.foreground(style, fg);
                let mut drawn = false;
                let mut text_drawn = false;
                for y in 0..style.height {
                    for x in start..start + width {
                        let offset = ((status.width * y + x) * 4) as usize;
                        let pixel = &rendered[offset..offset + 4];
                        if x < start + style.icon_size() {
                            for (channel, bg) in status.background().iter().enumerate() {
                                assert!((expected[channel].min(*bg)..=expected[channel].max(*bg))
                                    .contains(&pixel[channel]));
                            }
                            drawn |= pixel != status.background();
                        } else {
                            assert!(pixel == fg || pixel == status.background());
                            text_drawn |= pixel == fg;
                        }
                    }
                }
                assert!(drawn);
                assert_eq!(text_drawn, detail.value_len() > 0);
                start += width;
            }
            for (left, right) in [(8, 64), (start, status.width)] {
                assert!((0..style.height).any(|y| (left..right).any(|x| {
                    let offset = ((status.width * y + x) * 4) as usize;
                    rendered[offset..offset + 4] == fg
                })));
            }
        }
    }

    #[test]
    fn load_color_is_normalized_without_changing_displayed_load() {
        let style = Appearance {
            cpu_count: 4,
            ..DEFAULT
        };
        for (load, normalized) in [(299, 74), (300, 75), (599, 149), (600, 150)] {
            let detail = HoverDetail::Load(load, None);
            assert_eq!(
                detail.foreground(style, TEXT),
                style.cpu_colors.select(normalized)
            );
            assert_eq!(detail.value(), load_label(load));
        }
        assert_eq!(
            visible_widgets(style, 900, Resources::default(), None, None, None, None),
            [None; WIDGET_COUNT]
        );
    }

    #[test]
    fn custom_height_font_and_colors_keep_raster_and_hover_in_bounds() {
        for (height, font_size) in [(12, 8), (32, 12), (64, 32)] {
            let style = Appearance {
                height,
                font_size,
                cell_width: font_size,
                insert_background: [1, 2, 3, 255],
                normal_background: [4, 5, 6, 255],
                command_background: [7, 8, 9, 255],
                ..DEFAULT
            };
            let mut widgets = [None; WIDGET_COUNT];
            widgets[5] = Some(HoverDetail::Network(Network::Wifi));
            widgets[6] = Some(battery("99", "Charging"));
            let status = make_status(1000, style, widgets);
            let rendered = pixels(status, widgets);
            assert_eq!(rendered.len(), (1000 * height * 4) as usize);
            assert_eq!(rendered[..4], style.insert_background);
            assert_eq!(style.icon_size(), font_size);
            assert_eq!(status.slots[5], font_size + GAP);
            let start = 1000 - status.right_rail();
            assert!(status
                .hovered(start as f64, (height - 1) as f64, widgets)
                .is_some());
            assert!(status
                .hovered(start as f64, height as f64, widgets)
                .is_none());
            let normal = Status {
                mode: ToolbarMode::Normal,
                ..status
            };
            assert_eq!(pixels(normal, widgets)[..4], style.normal_background);
            let narrow = make_status(10, style, [None; WIDGET_COUNT]);
            assert_eq!(narrow.right_rail(), 0);
            assert_eq!(
                pixels(narrow, [None; WIDGET_COUNT]).len(),
                (10 * height * 4) as usize
            );
        }
    }
}
