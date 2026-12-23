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
        NETWORK_OFFLINE, NETWORK_WIFI, NETWORK_WIRED, RESOURCE_LOAD, RESOURCE_MEMORY,
        RESOURCE_TEMPERATURE, VOLUME_HIGH, VOLUME_OFF,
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
        (BATTERY_ICON_SIZE as i32).min(self.height - 4)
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

fn widget_display_changed(value: Widgets, previous: Widgets) -> bool {
    value
        .into_iter()
        .zip(previous)
        .any(|(value, previous)| match (value, previous) {
            (Some(HoverDetail::Memory(a, _)), Some(HoverDetail::Memory(b, _))) => a != b,
            (Some(HoverDetail::Load(a, _)), Some(HoverDetail::Load(b, _))) => a != b,
            (a, b) => a != b,
        })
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

    fn icon(self) -> &'static [u32; BATTERY_ICON_SIZE] {
        match self {
            Self::Memory(..) => &RESOURCE_MEMORY,
            Self::Load(..) => &RESOURCE_LOAD,
            Self::Temperature(_) => &RESOURCE_TEMPERATURE,
            Self::Volume(volume) if volume.is_silent() => &VOLUME_OFF,
            Self::Volume(_) => &VOLUME_HIGH,
            Self::Bluetooth(Bluetooth::Unblocked) => &BLUETOOTH_ON,
            Self::Bluetooth(Bluetooth::Blocked) => &BLUETOOTH_OFF,
            Self::Network(Network::Wifi) => &NETWORK_WIFI,
            Self::Network(Network::Wired) => &NETWORK_WIRED,
            Self::Network(Network::Offline) => &NETWORK_OFFLINE,
            Self::Battery(battery) if battery.is_charging() => &BATTERY_CHARGING,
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
                "Output volume {}{}",
                volume.label(),
                if volume.is_muted() { " (muted)" } else { "" }
            ),
            Self::Bluetooth(Bluetooth::Unblocked) => "Bluetooth radio unblocked".into(),
            Self::Bluetooth(Bluetooth::Blocked) => "Bluetooth radio blocked".into(),
            Self::Network(Network::Wifi) => "Wi-Fi link active".into(),
            Self::Network(Network::Wired) => "Wired link active".into(),
            Self::Network(Network::Offline) => "Network link disconnected".into(),
            Self::Battery(battery) => format!(
                "Battery {}% ({})",
                battery.percent(),
                if battery.is_charging() {
                    "charging"
                } else {
                    "not charging"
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
        } else if c.is_ascii() {
            c
        } else {
            '?'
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
    ClientCursor=WaylandSurfaceRenderElement<R>,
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
struct MonitorIndicator {
    number: usize,
    active: bool,
}

impl MonitorIndicator {
    fn width(self, style: Appearance) -> i32 {
        let digits = self.number.checked_ilog10().unwrap_or(0) as i32 + 1;
        // A square at ordinary font sizes; accommodate wider custom fonts
        // and multi-digit output numbers rather than clipping their labels.
        style.height.max(digits * style.cell_width + 4)
    }

    fn colors(self, style: Appearance) -> ([u8; 4], [u8; 4]) {
        if self.active {
            (
                style.active_monitor_background,
                style.active_monitor_foreground,
            )
        } else {
            (style.monitor_background, style.monitor_foreground)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Status {
    width: i32,
    mode: ToolbarMode,
    active_tab: usize,
    tabs: usize,
    monitor: Option<MonitorIndicator>,
    style: Appearance,
    slots: [i32; WIDGET_COUNT],
}

impl Status {
    fn monitor_width(self) -> i32 {
        self.monitor.map_or(0, |monitor| monitor.width(self.style))
    }

    fn label_start(self) -> i32 {
        PAD + self.monitor_width()
    }

    fn right_rail(self) -> i32 {
        if self.width - self.monitor_width() < self.style.clock_min_width() {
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
        let mut label = format!("{}/{}", self.active_tab + 1, self.tabs);
        let rail = self.right_rail();
        let right_reserve = if rail == 0 { 0 } else { rail + PAD };
        let columns = self
            .width
            .saturating_sub(self.label_start() + right_reserve)
            .max(0) as usize
            / self.style.cell_width as usize;
        let room = columns.saturating_sub(label.len() + 3);
        if !title.is_empty() && room > 0 {
            label.push_str(" | ");
            if title.len() > room && room >= 4 {
                label.push_str(&title[..room - 3]);
                label.push_str("...");
            } else {
                label.push_str(&title[..title.len().min(room)]);
            }
        }
        label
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

    fn paint(self, pixels: &mut [u8], title: &str, color: &[u8; 4]) {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&self.background());
        }
        self.paint_text_color(
            pixels,
            self.label_start() as usize,
            &self.label(title),
            color,
        );
        if let Some(monitor) = self.monitor {
            self.paint_monitor(pixels, monitor);
        }
    }

    fn paint_monitor(self, pixels: &mut [u8], monitor: MonitorIndicator) {
        let slot = self.monitor_width().min(self.width);
        let (background, foreground) = monitor.colors(self.style);
        for row in pixels.chunks_exact_mut(self.width as usize * 4) {
            for pixel in row[..slot as usize * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&background);
            }
        }
        let number = monitor.number.to_string();
        let text_width = number.len() as i32 * self.style.cell_width;
        self.paint_text_color(
            pixels,
            ((slot - text_width).max(0) / 2) as usize,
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
                self.paint_icon(pixels, next as usize, detail.icon());
                if detail.value_len() != 0 {
                    self.paint_text(
                        pixels,
                        (next + self.style.icon_size() + GAP) as usize,
                        &detail.value(),
                    );
                }
                next += width;
            }
        }
        Rectangle::new((start, 0).into(), (strip, self.style.height).into())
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

    fn paint_icon(self, pixels: &mut [u8], start: usize, rows: &[u32; BATTERY_ICON_SIZE]) {
        let size = self.style.icon_size() as usize;
        let foreground = self.foreground();
        let y0 = (self.style.height as usize - size) / 2;
        for y in 0..size {
            let row = rows[y * BATTERY_ICON_SIZE / size];
            for x in 0..size {
                if row & (1 << (x * BATTERY_ICON_SIZE / size)) != 0 {
                    let offset = ((y0 + y) * self.width as usize + start + x) * 4;
                    pixels[offset..offset + 4].copy_from_slice(&foreground);
                }
            }
        }
    }

    fn paint_text(self, pixels: &mut [u8], start: usize, text: &str) {
        self.paint_text_color(pixels, start, text, &self.foreground());
    }

    fn paint_text_color(self, pixels: &mut [u8], start: usize, text: &str, color: &[u8; 4]) {
        let width = self.width as usize;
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
        let monitor = state
            .monitor_number(output)
            .map(|number| MonitorIndicator { number, active });
        // The left badge occupies space only on multiple outputs. Keep
        // existing narrow-output widget selection and clock behavior.
        let content_width = width - monitor.map_or(0, |monitor| monitor.width(style));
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
            active_tab: workspace.active_tab,
            tabs: workspace.tabs.len(),
            monitor,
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
        let full_repaint = Some(status) != self.status
            || self.title != workspace.focused_title
            || self.command.as_deref() != command
            || self.command_error != command_error;
        if full_repaint || clock_changed || widgets_changed {
            let mut context = buffer.render();
            if self.status.is_some_and(|old| old.width != width) {
                context.resize(area.size);
                context.update_opaque_regions(Some(vec![area]));
            }
            context
                .draw::<_, std::convert::Infallible>(|pixels| {
                    if full_repaint {
                        if let Some(command) = command {
                            status.paint(pixels, &format!(":{command}"), &status.foreground());
                        } else if let Some(error) = command_error {
                            status.paint(pixels, error, &ERROR_TEXT);
                        } else {
                            status.paint(pixels, &workspace.focused_title, &status.foreground());
                        }
                    }
                    let clock_damage = (status.right_rail() != 0).then(|| {
                        let clock = self.clock.as_ref().map_or("", |(_, clock)| clock.as_str());
                        if full_repaint || widgets_changed {
                            status.paint_right_rail(pixels, clock, widgets)
                        } else {
                            // A minute tick need not repaint any other icon.
                            status.paint_clock(pixels, clock)
                        }
                    });
                    Ok(if full_repaint {
                        vec![area]
                    } else {
                        clock_damage.into_iter().collect()
                    })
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
            active_tab: 0,
            tabs: 1,
            monitor: None,
            style,
            slots: widgets.map(|detail| detail.map_or(0, |detail| style.widget_width(detail))),
        }
    }

    fn pixels(status: Status, widgets: Widgets) -> Vec<u8> {
        let mut pixels = vec![0; (status.width * status.style.height * 4) as usize];
        status.paint(&mut pixels, "example", &status.foreground());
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
    fn labels_use_one_based_tab_numbers_and_fit_a_clipped_output() {
        let status = Status {
            active_tab: 2,
            tabs: 5,
            ..make_status(17, DEFAULT, [None; WIDGET_COUNT])
        };
        assert_eq!(status.label("not enough room"), "3/5");
        let pixels = pixels(status, [None; WIDGET_COUNT]);
        assert_eq!(pixels[..4], DEFAULT.insert_background);
        assert!(pixels.chunks_exact(4).any(|pixel| pixel == TEXT));
        assert_eq!(height(24), 0);
        assert_eq!(height(25), 24);
    }

    #[test]
    fn monitor_badge_is_optional_and_focus_changes_only_its_square() {
        let style = Appearance {
            monitor_background: [1, 2, 3, 255],
            monitor_foreground: [4, 5, 6, 255],
            active_monitor_background: [7, 8, 9, 255],
            active_monitor_foreground: [10, 11, 12, 255],
            ..DEFAULT
        };
        let widgets = [None; WIDGET_COUNT];
        let single = make_status(440, style, widgets);
        let inactive = Status {
            monitor: Some(MonitorIndicator {
                number: 1,
                active: false,
            }),
            ..single
        };
        let active = Status {
            monitor: Some(MonitorIndicator {
                number: 1,
                active: true,
            }),
            ..inactive
        };
        let other = Status {
            monitor: Some(MonitorIndicator {
                number: 2,
                active: true,
            }),
            ..active
        };
        assert_eq!(single.monitor_width(), 0);
        assert_eq!(single.label_start(), PAD);
        assert_eq!(inactive.monitor_width(), style.height);
        assert_eq!(inactive.label_start(), PAD + style.height);
        assert_ne!(inactive, active);
        assert_eq!(pixels(single, widgets)[..4], style.insert_background);
        let before = pixels(inactive, widgets);
        let after = pixels(active, widgets);
        changed_only_in(&before, &after, 440, 0, style.height);
        changed_only_in(&after, &pixels(other, widgets), 440, 0, style.height);
        for (pixels, background, foreground) in [
            (&before, style.monitor_background, style.monitor_foreground),
            (
                &after,
                style.active_monitor_background,
                style.active_monitor_foreground,
            ),
        ] {
            let rows = pixels.chunks_exact(440 * 4);
            let mut has_foreground = false;
            for row in rows {
                for pixel in row[..(style.height as usize * 4)].chunks_exact(4) {
                    assert!(pixel == background || pixel == foreground);
                    has_foreground |= pixel == foreground;
                }
                assert_eq!(
                    row[style.height as usize * 4..style.height as usize * 4 + 4],
                    style.insert_background
                );
            }
            assert_eq!(pixels[..4], background);
            assert!(has_foreground);
        }
    }

    #[test]
    fn monitor_badge_reserves_title_and_clock_space_and_clips_on_narrow_outputs() {
        let widgets = [None; WIDGET_COUNT];
        let single = make_status(256, DEFAULT, widgets);
        let badge = Status {
            monitor: Some(MonitorIndicator {
                number: 12,
                active: true,
            }),
            ..single
        };
        assert_ne!(single.right_rail(), 0);
        assert_eq!(badge.right_rail(), 0);
        assert_eq!(badge.monitor_width(), DEFAULT.height);
        let narrow = Status { width: 7, ..badge };
        assert_eq!(
            pixels(narrow, widgets).len(),
            7 * DEFAULT.height as usize * 4
        );
        let wide_font = Appearance {
            cell_width: 24,
            ..DEFAULT
        };
        let wide_badge = Status {
            style: wide_font,
            ..badge
        };
        assert_eq!(wide_badge.monitor_width(), 52);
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
        let start = 440 - 136 - (20 + 3 + 32 + 3);
        assert_eq!(status.right_rail(), 194);
        changed_only_in(&before, &after, 440, start, start + 20);
        assert!((8..16).any(|y| (start + 23..start + 55).any(|x| {
            let offset = ((440 * y + x) * 4) as usize;
            after[offset..offset + 4] == TEXT
        })));
    }

    #[test]
    fn network_icons_use_one_compact_strip_without_disturbing_battery_or_clock() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[5] = Some(HoverDetail::Network(Network::Wifi));
        widgets[6] = Some(battery("80", "Charging"));
        let status = make_status(464, DEFAULT, widgets);
        assert_eq!(status.slots[5], 23);
        let wifi = pixels(status, widgets);
        widgets[5] = Some(HoverDetail::Network(Network::Wired));
        let wired = pixels(status, widgets);
        widgets[5] = Some(HoverDetail::Network(Network::Offline));
        let offline = pixels(status, widgets);
        let start = 464 - status.right_rail();
        changed_only_in(&wifi, &wired, 464, start, start + 20);
        changed_only_in(&wired, &offline, 464, start, start + 20);
        widgets[5] = None;
        let without = make_status(464, DEFAULT, widgets);
        assert_eq!(status.right_rail() - without.right_rail(), 23);
    }

    #[test]
    fn volume_mute_changes_only_its_strip_and_missing_audio_releases_space() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(32768, false)));
        widgets[5] = Some(HoverDetail::Network(Network::Wifi));
        widgets[6] = Some(battery("80", "Charging"));
        let status = make_status(536, DEFAULT, widgets);
        let before = pixels(status, widgets);
        widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(32768, true)));
        let after = pixels(status, widgets);
        let start = 536 - status.right_rail();
        changed_only_in(&before, &after, 536, start, start + 20);
        widgets[3] = None;
        let without = make_status(536, DEFAULT, widgets);
        assert_eq!(status.right_rail() - without.right_rail(), 50);
    }

    #[test]
    fn bluetooth_radio_icons_change_only_their_pixels_and_absence_releases_space() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(32768, false)));
        widgets[4] = Some(HoverDetail::Bluetooth(Bluetooth::Unblocked));
        widgets[5] = Some(HoverDetail::Network(Network::Wifi));
        widgets[6] = Some(battery("80", "Charging"));
        let status = make_status(560, DEFAULT, widgets);
        let before = pixels(status, widgets);
        widgets[4] = Some(HoverDetail::Bluetooth(Bluetooth::Blocked));
        let after = pixels(status, widgets);
        let start = 560 - status.right_rail() + status.slots[3];
        changed_only_in(&before, &after, 560, start, start + 20);
        widgets[4] = None;
        let without = make_status(560, DEFAULT, widgets);
        assert_eq!(status.right_rail() - without.right_rail(), 23);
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
            Some(Volume::from_pulse(32768, true)),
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
    fn titles_are_single_line_and_truncated_after_the_tab_status() {
        assert_eq!(display_title("  shell\n\t日\u{001b}a  "), "shell  ? a");
        let status = make_status(208, DEFAULT, [None; WIDGET_COUNT]);
        assert_eq!(status.label("wev"), "1/1 | wev");
        assert_eq!(
            status.label("Long title forever"),
            "1/1 | Long title forever"
        );
        assert_eq!(display_title(&"x".repeat(520)).len(), 515);
    }

    #[test]
    fn widget_widths_follow_text_and_leave_three_blank_pixels() {
        let mut widgets = [None; WIDGET_COUNT];
        widgets[0] = Some(HoverDetail::Memory(9, None));
        widgets[1] = Some(HoverDetail::Load(99999, None));
        widgets[2] = Some(HoverDetail::Temperature(-50));
        widgets[3] = Some(HoverDetail::Volume(Volume::from_pulse(u32::MAX, false)));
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
    fn all_visible_toolbar_glyphs_use_the_mode_foreground() {
        let style = Appearance {
            insert_foreground: [255, 220, 120, 255],
            normal_foreground: [150, 210, 255, 255],
            command_foreground: [200, 160, 230, 255],
            ..DEFAULT
        };
        let mut widgets = [None; WIDGET_COUNT];
        widgets[6] = Some(battery("80", "Charging"));
        for (mode, fg) in [
            (ToolbarMode::Insert, style.insert_foreground),
            (ToolbarMode::Normal, style.normal_foreground),
            (ToolbarMode::Command, style.command_foreground),
        ] {
            let status = Status {
                mode,
                ..make_status(440, style, widgets)
            };
            let rendered = pixels(status, widgets);
            // Title and right rail (icon, numeric value, and clock) all
            // use the selected color. No stale default text color remains.
            assert!(rendered
                .chunks_exact(4)
                .all(|p| p == fg || p == status.background()));
            let rail = 440 - status.right_rail();
            for (start, end) in [(8, 56), (rail, rail + 20), (rail + 23, 304), (304, 440)] {
                assert!((0..style.height).any(|y| (start..end).any(|x| {
                    let offset = ((440 * y + x) * 4) as usize;
                    rendered[offset..offset + 4] == fg
                })));
            }
        }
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
            assert_eq!(status.slots[5], style.icon_size() + GAP);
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
