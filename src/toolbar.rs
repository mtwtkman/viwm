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

const HEIGHT: i32 = 24;
const CLOCK_MIN_WIDTH: i32 = 256;
const CLOCK_STRIP: i32 = 136;
const BATTERY_STRIP: i32 = 72;
const NETWORK_STRIP: i32 = 24;
const BLUETOOTH_STRIP: i32 = 24;
const VOLUME_STRIP: i32 = 72;
const RESOURCE_STRIP: i32 = 72;
const BATTERY_MIN_WIDTH: i32 = CLOCK_MIN_WIDTH + BATTERY_STRIP;

pub(crate) fn resource_fits(width: i32, output_height: i32) -> bool {
    width >= CLOCK_MIN_WIDTH + RESOURCE_STRIP && height(output_height) > 0
}

fn resource_width(value: Resources) -> i32 {
    RESOURCE_STRIP
        * (i32::from(value.memory_percent.is_some())
            + i32::from(value.load_hundredths.is_some())
            + i32::from(value.temperature_c.is_some()))
}

fn fit_resources(value: Resources, mut available: i32) -> Resources {
    let mut take = |present: bool| {
        if present && available >= RESOURCE_STRIP {
            available -= RESOURCE_STRIP;
            true
        } else {
            false
        }
    };
    let memory_percent = value.memory_percent.filter(|_| take(true));
    let load_hundredths = value.load_hundredths.filter(|_| take(true));
    Resources {
        memory_percent,
        memory_mib: memory_percent.and(value.memory_mib),
        load_hundredths,
        load_5_15: load_hundredths.and(value.load_5_15),
        temperature_c: value.temperature_c.filter(|_| take(true)),
    }
}

fn resource_display_changed(value: Resources, previous: Resources) -> bool {
    value.memory_percent != previous.memory_percent
        || value.load_hundredths != previous.load_hundredths
        || value.temperature_c != previous.temperature_c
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
const INSERT: [u8; 4] = [0x20, 0x2b, 0x43, 0xff];
const NORMAL: [u8; 4] = [0x31, 0x45, 0x33, 0xff];
const TEXT: [u8; 4] = [0xef, 0xf2, 0xf6, 0xff];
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
    if output_height > HEIGHT {
        HEIGHT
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
struct Status {
    width: i32,
    mode: InputMode,
    active_tab: usize,
    tabs: usize,
    has_battery: bool,
    has_network: bool,
    has_bluetooth: bool,
    resource_width: i32,
    has_volume: bool,
}

impl Status {
    fn right_rail(self) -> i32 {
        if self.width < CLOCK_MIN_WIDTH {
            0
        } else {
            CLOCK_STRIP
                + if self.has_battery { BATTERY_STRIP } else { 0 }
                + if self.has_network { NETWORK_STRIP } else { 0 }
                + if self.has_volume { VOLUME_STRIP } else { 0 }
                + if self.has_bluetooth {
                    BLUETOOTH_STRIP
                } else {
                    0
                }
                + self.resource_width
        }
    }

    fn hovered(
        self,
        x: f64,
        y: f64,
        resources: Resources,
        volume: Option<Volume>,
        bluetooth: Option<Bluetooth>,
        network: Option<Network>,
        battery: Option<Battery>,
    ) -> Option<(HoverDetail, i32)> {
        if !(0.0..HEIGHT as f64).contains(&y) || self.width < CLOCK_MIN_WIDTH {
            return None;
        }
        let mut start = self.width - self.right_rail();
        let slots = [
            (
                resources
                    .memory_percent
                    .map(|v| HoverDetail::Memory(v, resources.memory_mib)),
                RESOURCE_STRIP,
            ),
            (
                resources
                    .load_hundredths
                    .map(|v| HoverDetail::Load(v, resources.load_5_15)),
                RESOURCE_STRIP,
            ),
            (
                resources.temperature_c.map(HoverDetail::Temperature),
                RESOURCE_STRIP,
            ),
            (volume.map(HoverDetail::Volume), VOLUME_STRIP),
            (bluetooth.map(HoverDetail::Bluetooth), BLUETOOTH_STRIP),
            (network.map(HoverDetail::Network), NETWORK_STRIP),
            (battery.map(HoverDetail::Battery), BATTERY_STRIP),
        ];
        for (detail, width) in slots {
            if let Some(detail) = detail {
                let end = start + width;
                if (start as f64..end as f64).contains(&x) {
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
        let right_reserve = if rail == 0 { 0 } else { rail + 8 };
        let columns = self.width.saturating_sub(8 + right_reserve).max(0) as usize / 8;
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
            InputMode::Insert => INSERT,
            InputMode::Normal => NORMAL,
        }
    }

    fn paint(self, pixels: &mut [u8], title: &str, color: &[u8; 4]) {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&self.background());
        }
        self.paint_text_color(pixels, 8, &self.label(title), color);
    }

    fn paint_right_rail(
        self,
        pixels: &mut [u8],
        clock: &str,
        battery: Option<Battery>,
        network: Option<Network>,
        volume: Option<Volume>,
        bluetooth: Option<Bluetooth>,
        resources: Resources,
    ) -> Rectangle<i32, smithay::utils::Buffer> {
        let strip = self.right_rail();
        let start = self.width - strip;
        for row in pixels.chunks_exact_mut(self.width as usize * 4) {
            for pixel in row[start as usize * 4..].chunks_exact_mut(4) {
                pixel.copy_from_slice(&self.background());
            }
        }
        self.paint_text(pixels, (self.width - CLOCK_STRIP) as usize, clock);
        let mut next = start;
        if let Some(percent) = resources.memory_percent {
            self.paint_icon(pixels, next as usize, &RESOURCE_MEMORY);
            self.paint_text(
                pixels,
                next as usize + BATTERY_ICON_SIZE + 4,
                &format!("{percent}%"),
            );
            next += RESOURCE_STRIP;
        }
        if let Some(load) = resources.load_hundredths {
            self.paint_icon(pixels, next as usize, &RESOURCE_LOAD);
            let label = load_label(load);
            self.paint_text(pixels, next as usize + BATTERY_ICON_SIZE + 4, &label);
            next += RESOURCE_STRIP;
        }
        if let Some(temp) = resources.temperature_c {
            self.paint_icon(pixels, next as usize, &RESOURCE_TEMPERATURE);
            self.paint_text(
                pixels,
                next as usize + BATTERY_ICON_SIZE + 4,
                &format!("{temp}C"),
            );
            next += RESOURCE_STRIP;
        }
        if let Some(volume) = volume {
            let mask = if volume.is_silent() {
                &VOLUME_OFF
            } else {
                &VOLUME_HIGH
            };
            self.paint_icon(pixels, next as usize, mask);
            self.paint_text(
                pixels,
                next as usize + BATTERY_ICON_SIZE + 4,
                &volume.label(),
            );
        }
        let bluetooth_start = next + if volume.is_some() { VOLUME_STRIP } else { 0 };
        if let Some(bluetooth) = bluetooth {
            let mask = match bluetooth {
                Bluetooth::Unblocked => &BLUETOOTH_ON,
                Bluetooth::Blocked => &BLUETOOTH_OFF,
            };
            self.paint_icon(pixels, bluetooth_start as usize + 2, mask);
        }
        let network_start = bluetooth_start
            + if bluetooth.is_some() {
                BLUETOOTH_STRIP
            } else {
                0
            };
        let battery_start = network_start + if network.is_some() { NETWORK_STRIP } else { 0 };
        if let Some(network) = network {
            let mask = match network {
                Network::Wifi => &NETWORK_WIFI,
                Network::Wired => &NETWORK_WIRED,
                Network::Offline => &NETWORK_OFFLINE,
            };
            self.paint_icon(pixels, network_start as usize + 2, mask);
        }
        if let Some(battery) = battery {
            let mask = if battery.is_charging() {
                &BATTERY_CHARGING
            } else {
                &BATTERY_OUTLINE
            };
            self.paint_icon(pixels, battery_start as usize, mask);
            self.paint_text(
                pixels,
                battery_start as usize + BATTERY_ICON_SIZE + 4,
                &format!("{}%", battery.percent()),
            );
        }
        Rectangle::new((start, 0).into(), (strip, HEIGHT).into())
    }

    fn paint_clock(self, pixels: &mut [u8], clock: &str) -> Rectangle<i32, smithay::utils::Buffer> {
        let start = self.width - CLOCK_STRIP;
        for row in pixels.chunks_exact_mut(self.width as usize * 4) {
            for pixel in row[start as usize * 4..].chunks_exact_mut(4) {
                pixel.copy_from_slice(&self.background());
            }
        }
        self.paint_text(pixels, start as usize, clock);
        Rectangle::new((start, 0).into(), (CLOCK_STRIP, HEIGHT).into())
    }

    fn paint_icon(self, pixels: &mut [u8], start: usize, rows: &[u32; BATTERY_ICON_SIZE]) {
        let y0 = (HEIGHT as usize - BATTERY_ICON_SIZE) / 2;
        for (y, row) in rows.iter().enumerate() {
            for x in 0..BATTERY_ICON_SIZE {
                if row & (1 << x) != 0 {
                    let offset = ((y0 + y) * self.width as usize + start + x) * 4;
                    pixels[offset..offset + 4].copy_from_slice(&TEXT);
                }
            }
        }
    }

    fn paint_text(self, pixels: &mut [u8], start: usize, text: &str) {
        self.paint_text_color(pixels, start, text, &TEXT);
    }

    fn paint_text_color(self, pixels: &mut [u8], start: usize, text: &str, color: &[u8; 4]) {
        let width = self.width as usize;
        for (column, c) in text.chars().enumerate() {
            let x0 = start + column * 8;
            if x0 + 8 > width {
                break;
            }
            if let Some(glyph) = BASIC_FONTS.get(c) {
                for (y, bits) in glyph.into_iter().enumerate() {
                    for x in 0..8 {
                        if bits & (1 << x) != 0 {
                            let offset = ((y + 8) * width + x0 + x) * 4;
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
    battery: Option<Battery>,
    network: Option<Network>,
    volume: Option<Volume>,
    bluetooth: Option<Bluetooth>,
    resources: Resources,
    clock_deadline: Option<Instant>,
}

impl Toolbar {
    pub(crate) fn clock_deadline(&self) -> Option<Instant> {
        self.clock_deadline
    }

    fn refresh_clock(&mut self, width: i32) -> bool {
        if width < CLOCK_MIN_WIDTH {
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
    ) -> Result<[Option<MemoryRenderBufferRenderElement<GlesRenderer>>; 2], GlesError> {
        if !state.show_toolbar() || width <= 0 || height(output_height) == 0 {
            self.clock_deadline = None;
            self.popup = None;
            return Ok([None, None]);
        }
        let battery = if width >= BATTERY_MIN_WIDTH {
            state.battery
        } else {
            None
        };
        let network_min_width =
            CLOCK_MIN_WIDTH + NETWORK_STRIP + if battery.is_some() { BATTERY_STRIP } else { 0 };
        let network = if width >= network_min_width {
            state.network
        } else {
            None
        };
        let volume_min_width = CLOCK_MIN_WIDTH
            + VOLUME_STRIP
            + if battery.is_some() { BATTERY_STRIP } else { 0 }
            + if network.is_some() { NETWORK_STRIP } else { 0 };
        let volume = if width >= volume_min_width {
            state.volume
        } else {
            None
        };
        let bluetooth_min_width = volume_min_width - VOLUME_STRIP
            + BLUETOOTH_STRIP
            + if volume.is_some() { VOLUME_STRIP } else { 0 };
        let bluetooth = if width >= bluetooth_min_width {
            state.bluetooth
        } else {
            None
        };
        let fixed_minimum = bluetooth_min_width - BLUETOOTH_STRIP
            + if bluetooth.is_some() {
                BLUETOOTH_STRIP
            } else {
                0
            };
        let resources = fit_resources(state.resources, width - fixed_minimum);
        let resources_changed = resource_display_changed(resources, self.resources);
        let bluetooth_changed = bluetooth != self.bluetooth;
        let volume_changed = volume != self.volume;
        let battery_changed = battery != self.battery;
        let network_changed = network != self.network;
        let status = Status {
            width,
            mode: state.input_mode,
            active_tab: state.active_tab,
            tabs: state.tabs.len(),
            has_battery: battery.is_some(),
            has_network: network.is_some(),
            has_bluetooth: bluetooth.is_some(),
            resource_width: resource_width(resources),
            has_volume: volume.is_some(),
        };
        let clock_changed = self.refresh_clock(width);
        let pointer = state
            .seat
            .get_pointer()
            .map(|pointer| pointer.current_location());
        let command = state.modal_sequence.command();
        // Commands and errors always take precedence over contextual help.
        let hover_detail = if command.is_none() && state.command_error.is_none() {
            pointer.and_then(|position| {
                status.hovered(
                    position.x, position.y, resources, volume, bluetooth, network, battery,
                )
            })
        } else {
            None
        };
        let area = Rectangle::from_size((width, HEIGHT).into());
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
            || self.title != state.focused_title
            || self.command.as_deref() != command
            || self.command_error != state.command_error;
        if full_repaint
            || clock_changed
            || battery_changed
            || network_changed
            || volume_changed
            || bluetooth_changed
            || resources_changed
        {
            let mut context = buffer.render();
            if self.status.is_some_and(|old| old.width != width) {
                context.resize(area.size);
                context.update_opaque_regions(Some(vec![area]));
            }
            context
                .draw::<_, std::convert::Infallible>(|pixels| {
                    if full_repaint {
                        if let Some(command) = command {
                            status.paint(pixels, &format!(":{command}"), &TEXT);
                        } else if let Some(error) = state.command_error {
                            status.paint(pixels, error, &ERROR_TEXT);
                        } else {
                            status.paint(pixels, &state.focused_title, &TEXT);
                        }
                    }
                    let clock_damage = (width >= CLOCK_MIN_WIDTH).then(|| {
                        let clock = self.clock.as_ref().map_or("", |(_, clock)| clock.as_str());
                        if full_repaint
                            || battery_changed
                            || network_changed
                            || volume_changed
                            || bluetooth_changed
                            || resources_changed
                        {
                            status.paint_right_rail(
                                pixels, clock, battery, network, volume, bluetooth, resources,
                            )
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
            self.battery = battery;
            self.network = network;
            self.volume = volume;
            self.bluetooth = bluetooth;
            self.resources = resources;
            self.title.clone_from(&state.focused_title);
            self.command = command.map(str::to_owned);
            self.command_error = state.command_error;
        }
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
        if let Some((detail, anchor)) = hover_detail.filter(|_| output_height >= HEIGHT * 2) {
            // Only allocate/repaint a tiny overlay while the pointer is over a
            // widget. Its position is anchored to the widget, not the pointer.
            // It never changes client geometry or steals pointer/keyboard focus.
            if !self
                .popup
                .as_ref()
                .is_some_and(|popup| popup.detail == detail && popup.output_width == width)
            {
                let label = detail.label();
                let popup_width = (16 + label.len() as i32 * 8).min(width);
                let area = Rectangle::from_size((popup_width, HEIGHT).into());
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
                        .paint_text(pixels, 8, &label);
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
                (x as f64, HEIGHT as f64),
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
    use super::{display_title, height, minute_remainder, Status, HEIGHT, INSERT, TEXT};
    use crate::{input::InputMode, network::Network, power::Battery, resources::Resources};
    use std::time::Duration;

    #[test]
    fn labels_use_one_based_tab_numbers_and_fit_a_clipped_output() {
        let status = Status {
            width: 17,
            mode: InputMode::Insert,
            active_tab: 2,
            tabs: 5,
            has_battery: false,
            has_network: false,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: false,
        };
        assert_eq!(status.label("not enough room"), "3/5");
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels, "", &TEXT);
        assert_eq!(pixels[..4], INSERT);
        assert!(pixels.chunks_exact(4).any(|pixel| pixel == TEXT));
        assert_eq!(height(24), 0);
        assert_eq!(height(25), 24);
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
        let status = Status {
            width: 256,
            mode: InputMode::Insert,
            active_tab: 0,
            tabs: 1,
            has_battery: false,
            has_network: false,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: false,
        };
        let title = "long title that should not overwrite the clock";
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels, title, &TEXT);
        let before = pixels.clone();
        let damage = status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            None,
            None,
            None,
            None,
            Resources::default(),
        );
        assert_eq!(damage.loc.x, 120);
        assert_eq!(damage.size.w, 136);
        let rail = 120 * 4;
        for (row, old) in pixels.chunks_exact(1024).zip(before.chunks_exact(1024)) {
            assert_eq!(row[..rail], old[..rail]);
        }
        assert_ne!(pixels, before);
    }

    #[test]
    fn minute_change_only_damages_combined_date_time_strip() {
        let status = Status {
            width: 440,
            mode: InputMode::Normal,
            active_tab: 0,
            tabs: 2,
            has_battery: true,
            has_network: false,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: false,
        };
        let mut pixels = vec![0; 440 * 24 * 4];
        status.paint(&mut pixels, "title", &TEXT);
        status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Battery::parse("Battery", "System", "1", "90", "Charging"),
            None,
            None,
            None,
            Resources::default(),
        );
        let before = pixels.clone();
        let damage = status.paint_clock(&mut pixels, "2026-12-22 00:00");
        assert_eq!(damage.loc.x, 304);
        assert_eq!(damage.size.w, 136);
        for (row, old) in pixels
            .chunks_exact(440 * 4)
            .zip(before.chunks_exact(440 * 4))
        {
            assert_eq!(&row[..304 * 4], &old[..304 * 4]);
        }
        assert_ne!(pixels, before);
    }

    #[test]
    fn battery_is_drawn_left_of_date_and_clock() {
        let status = Status {
            width: 440,
            mode: InputMode::Insert,
            active_tab: 0,
            tabs: 1,
            has_battery: true,
            has_network: false,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: false,
        };
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels, "example", &TEXT);
        let charging = Battery::parse("Battery", "System", "1", "100", "Charging").unwrap();
        let discharging = Battery::parse("Battery", "System", "1", "100", "Discharging").unwrap();
        let damage = status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(charging),
            None,
            None,
            None,
            Resources::default(),
        );
        let charged_pixels = pixels.clone();
        status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(discharging),
            None,
            None,
            None,
            Resources::default(),
        );
        assert_eq!(damage.loc.x, 232);
        assert_eq!(damage.size.w, 208);
        let mut changes = 0;
        for (row, charged) in pixels
            .chunks_exact(1760)
            .zip(charged_pixels.chunks_exact(1760))
        {
            assert_eq!(row[..232 * 4], charged[..232 * 4]);
            assert_eq!(row[252 * 4..], charged[252 * 4..]);
            changes += (row[232 * 4..252 * 4] != charged[232 * 4..252 * 4]) as usize;
        }
        assert!(changes > 0);
        for (start, end) in [(232, 252), (256, 288), (304, 344), (352, 392)] {
            assert!((8..16).any(|y| (start..end).any(|x| {
                let offset = (440 * y + x) * 4;
                pixels[offset..offset + 4] == TEXT
            })));
        }
    }

    #[test]
    fn network_icons_use_one_compact_strip_without_disturbing_battery_or_clock() {
        let status = Status {
            width: 464,
            mode: InputMode::Insert,
            active_tab: 0,
            tabs: 1,
            has_battery: true,
            has_network: true,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: false,
        };
        let battery = Battery::parse("Battery", "System", "1", "80", "Charging").unwrap();
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels, "example", &TEXT);
        let damage = status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            Some(Network::Wifi),
            None,
            None,
            Resources::default(),
        );
        assert_eq!(damage.size.w, 232);
        assert_eq!(damage.loc.x, 232);
        let wifi = pixels.clone();
        status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            Some(Network::Wired),
            None,
            None,
            Resources::default(),
        );
        let wired = pixels.clone();
        status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            Some(Network::Offline),
            None,
            None,
            Resources::default(),
        );
        assert_ne!(wifi, wired);
        assert_ne!(wired, pixels);
        assert_ne!(wifi, pixels);
        for ((row, old), wired) in pixels
            .chunks_exact(464 * 4)
            .zip(wifi.chunks_exact(464 * 4))
            .zip(wired.chunks_exact(464 * 4))
        {
            assert_eq!(&row[..232 * 4], &old[..232 * 4]);
            assert_eq!(&row[256 * 4..], &old[256 * 4..]);
            assert_eq!(&wired[256 * 4..], &old[256 * 4..]);
        }
        let no_network = Status {
            has_network: false,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: false,
            ..status
        };
        assert_eq!(no_network.right_rail(), 208);
    }

    #[test]
    fn volume_mute_changes_only_its_strip_and_missing_audio_releases_space() {
        use crate::volume::Volume;
        let status = Status {
            width: 536,
            mode: InputMode::Insert,
            active_tab: 0,
            tabs: 1,
            has_battery: true,
            has_network: true,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: true,
        };
        let battery = Battery::parse("Battery", "System", "1", "80", "Charging").unwrap();
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels, "example", &TEXT);
        let damage = status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            Some(Network::Wifi),
            Some(Volume::from_pulse(32768, false)),
            None,
            Resources::default(),
        );
        assert_eq!(damage.loc.x, 232);
        assert_eq!(damage.size.w, 304);
        let unmuted = pixels.clone();
        status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            Some(Network::Wifi),
            Some(Volume::from_pulse(32768, true)),
            None,
            Resources::default(),
        );
        assert_ne!(pixels, unmuted);
        for (row, old) in pixels
            .chunks_exact(536 * 4)
            .zip(unmuted.chunks_exact(536 * 4))
        {
            assert_eq!(&row[..232 * 4], &old[..232 * 4]);
            assert_eq!(&row[252 * 4..], &old[252 * 4..]);
        }
        assert_eq!(
            Status {
                has_volume: false,
                ..status
            }
            .right_rail(),
            232
        );
    }

    #[test]
    fn bluetooth_radio_icons_change_only_their_pixels_and_absence_releases_space() {
        use crate::{bluetooth::Bluetooth, volume::Volume};
        let status = Status {
            width: 560,
            mode: InputMode::Insert,
            active_tab: 0,
            tabs: 1,
            has_battery: true,
            has_network: true,
            has_volume: true,
            has_bluetooth: true,
            resource_width: 0,
        };
        let battery = Battery::parse("Battery", "System", "1", "80", "Charging").unwrap();
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels, "example", &TEXT);
        let damage = status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            Some(Network::Wifi),
            Some(Volume::from_pulse(32768, false)),
            Some(Bluetooth::Unblocked),
            Resources::default(),
        );
        assert_eq!(damage.loc.x, 232);
        assert_eq!(damage.size.w, 328);
        let unblocked = pixels.clone();
        status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            Some(Network::Wifi),
            Some(Volume::from_pulse(32768, false)),
            Some(Bluetooth::Blocked),
            Resources::default(),
        );
        assert_ne!(pixels, unblocked);
        for (row, old) in pixels
            .chunks_exact(560 * 4)
            .zip(unblocked.chunks_exact(560 * 4))
        {
            assert_eq!(&row[..304 * 4], &old[..304 * 4]);
            assert_eq!(&row[328 * 4..], &old[328 * 4..]);
        }
        assert_eq!(
            Status {
                has_bluetooth: false,
                resource_width: 0,
                ..status
            }
            .right_rail(),
            304
        );
    }

    #[test]
    fn resource_fields_fit_independently_and_updates_preserve_other_widgets() {
        use super::{fit_resources, resource_width};
        let all = Resources {
            memory_percent: Some(25),
            load_hundredths: Some(123),
            temperature_c: Some(45),
            ..Resources::default()
        };
        assert_eq!(resource_width(all), 216);
        let partial = fit_resources(all, 144);
        assert_eq!(partial.temperature_c, None);
        assert_eq!(resource_width(partial), 144);
        assert_eq!(fit_resources(all, 0), Resources::default());
        let status = Status {
            width: 704,
            mode: InputMode::Insert,
            active_tab: 0,
            tabs: 1,
            has_battery: true,
            has_network: false,
            has_volume: false,
            has_bluetooth: false,
            resource_width: 216,
        };
        let battery = Battery::parse("Battery", "System", "1", "80", "Charging").unwrap();
        let mut pixels = vec![0; status.width as usize * HEIGHT as usize * 4];
        status.paint(&mut pixels, "example", &TEXT);
        let damage = status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            None,
            None,
            None,
            all,
        );
        assert_eq!(damage.size.w, 424);
        assert_eq!(damage.loc.x, 280);
        let old = pixels.clone();
        status.paint_right_rail(
            &mut pixels,
            "2026-12-21 23:59",
            Some(battery),
            None,
            None,
            None,
            Resources {
                memory_percent: Some(26),
                ..all
            },
        );
        assert_ne!(old, pixels);
        for (row, previous) in pixels.chunks_exact(704 * 4).zip(old.chunks_exact(704 * 4)) {
            assert_eq!(&row[..280 * 4], &previous[..280 * 4]);
            assert_eq!(&row[352 * 4..], &previous[352 * 4..]);
        }
        assert_eq!(
            Status {
                resource_width: 0,
                ..status
            }
            .right_rail(),
            208
        );
    }

    #[test]
    fn hover_uses_actual_visible_rail_and_existing_sample_details() {
        use super::{resource_display_changed, HoverDetail};
        use crate::{bluetooth::Bluetooth, volume::Volume};
        let resources = Resources {
            memory_percent: Some(25),
            memory_mib: Some((2048, 8192)),
            load_hundredths: Some(123),
            load_5_15: Some((234, 345)),
            temperature_c: None,
        };
        let volume = Some(Volume::from_pulse(32768, true));
        let battery = Battery::parse("Battery", "System", "1", "80", "Charging");
        let status = Status {
            width: 776,
            mode: InputMode::Insert,
            active_tab: 0,
            tabs: 1,
            has_battery: true,
            has_network: true,
            has_volume: true,
            has_bluetooth: true,
            resource_width: 144,
        };
        let hit = |x, y| {
            status
                .hovered(
                    x,
                    y,
                    resources,
                    volume,
                    Some(Bluetooth::Blocked),
                    Some(Network::Wifi),
                    battery,
                )
                .map(|(detail, _)| detail)
        };
        assert_eq!(status.right_rail(), 472);
        assert_eq!(hit(303.9, 12.0), None);
        assert_eq!(hit(304.0, 12.0).unwrap().label(), "RAM 2048/8192 MiB (25%)");
        assert_eq!(
            hit(376.0, 12.0).unwrap().label(),
            "Load 1/5/15m: 1.23 / 2.34 / 3.45"
        );
        assert_eq!(
            hit(448.0, 12.0).unwrap().label(),
            "Output volume 50% (muted)"
        );
        assert_eq!(
            hit(520.0, 12.0),
            Some(HoverDetail::Bluetooth(Bluetooth::Blocked))
        );
        assert_eq!(hit(544.0, 12.0), Some(HoverDetail::Network(Network::Wifi)));
        assert_eq!(hit(568.0, 12.0).unwrap().label(), "Battery 80% (charging)");
        assert_eq!(hit(640.0, 12.0), None); // the date/time strip does not show a tooltip
        assert_eq!(hit(304.0, 24.0), None);
        let changed = Resources {
            memory_mib: Some((2049, 8192)),
            ..resources
        };
        assert!(!resource_display_changed(changed, resources)); // detail-only change should not redraw idle bar
        assert_ne!(
            HoverDetail::Memory(25, changed.memory_mib),
            HoverDetail::Memory(25, resources.memory_mib)
        );
    }

    #[test]
    fn titles_are_single_line_and_truncated_after_the_tab_status() {
        assert_eq!(display_title("  shell\n\t日\u{001b}a  "), "shell  ? a");
        let status = Status {
            width: 208,
            mode: InputMode::Normal,
            active_tab: 0,
            tabs: 1,
            has_battery: false,
            has_network: false,
            has_bluetooth: false,
            resource_width: 0,
            has_volume: false,
        };
        assert_eq!(status.label("wev"), "1/1 | wev");
        assert_eq!(
            status.label("Long title forever"),
            "1/1 | Long title forever"
        );
        assert_eq!(display_title(&"x".repeat(520)).len(), 515);
    }
}
