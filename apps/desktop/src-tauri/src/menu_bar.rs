use std::sync::atomic::{AtomicBool, Ordering};

use crate::quota_headroom::{OverallQuotaHeadroom, RevisionedOverallQuotaHeadroom};

/// The "Show used quota" display setting. The webview owns the setting and
/// sends it at startup and on each change.
static SHOW_USED_QUOTA: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_show_used_quota(used: bool) {
    SHOW_USED_QUOTA.store(used, Ordering::Relaxed);
}

const COMPACT_APP_BAR_MARK: &[u8] =
    include_bytes!("../../../../packages/ui/src/assets/brand/grass-glyph-white.png");
const CANVAS_WIDTH: u32 = 356;
const CANVAS_HEIGHT: u32 = 320;
const MARK_LEFT: u32 = 50;
const METER_LEFT: u32 = 12;
const METER_TOP: u32 = 264;
const METER_WIDTH: u32 = 332;
const METER_HEIGHT: u32 = 48;
const TRACK_ALPHA: u8 = 96;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MenuBarVisibleState {
    MarkOnly,
    Meter {
        fill_width: u32,
        rounded_percent: u8,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MenuBarPresentation {
    pub(crate) revision: u64,
    pub(crate) visible: MenuBarVisibleState,
}

pub(crate) struct MenuBarDelivery {
    current: MenuBarPresentation,
}

impl MenuBarDelivery {
    pub(crate) fn install<E>(
        initial: MenuBarPresentation,
        mut replace: impl FnMut(&MenuBarVisibleState) -> Result<(), E>,
    ) -> Result<Self, E> {
        replace(&initial.visible)?;
        Ok(Self { current: initial })
    }

    pub(crate) fn accept<E>(
        &mut self,
        next: MenuBarPresentation,
        mut replace: impl FnMut(&MenuBarVisibleState) -> Result<(), E>,
    ) -> Result<bool, E> {
        if next.revision <= self.current.revision {
            return Ok(false);
        }
        if next.visible == self.current.visible {
            self.current.revision = next.revision;
            return Ok(false);
        }
        replace(&next.visible)?;
        self.current = next;
        Ok(true)
    }
}

impl From<RevisionedOverallQuotaHeadroom> for MenuBarPresentation {
    fn from(value: RevisionedOverallQuotaHeadroom) -> Self {
        Self {
            revision: value.revision,
            visible: MenuBarVisibleState::from_headroom_as(
                value.headroom,
                SHOW_USED_QUOTA.load(Ordering::Relaxed),
            ),
        }
    }
}

impl MenuBarVisibleState {
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn from_headroom(headroom: OverallQuotaHeadroom) -> Self {
        Self::from_headroom_as(headroom, false)
    }

    /// With `used`, the meter and label show the used share instead of the
    /// remaining share.
    pub(crate) fn from_headroom_as(headroom: OverallQuotaHeadroom, used: bool) -> Self {
        let OverallQuotaHeadroom::Calculated {
            remaining_percent, ..
        } = headroom
        else {
            return Self::MarkOnly;
        };
        let remaining_percent = remaining_percent.clamp(0.0, 100.0);
        let percent = if used {
            100.0 - remaining_percent
        } else {
            remaining_percent
        };
        Self::Meter {
            fill_width: ((percent / 100.0) * f64::from(METER_WIDTH)).round() as u32,
            rounded_percent: percent.round() as u8,
        }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Self::MarkOnly => "TouchGrassBar".to_owned(),
            Self::Meter {
                rounded_percent, ..
            } => format!("TouchGrassBar — {rounded_percent}%"),
        }
    }

    pub(crate) fn rendered_icon(&self) -> tauri::Result<tauri::image::Image<'static>> {
        let mark = tauri::image::Image::from_bytes(COMPACT_APP_BAR_MARK)?;
        debug_assert_eq!(mark.width(), 256);
        debug_assert!(mark.height() < CANVAS_HEIGHT);
        let mut rgba = vec![0; (CANVAS_WIDTH * CANVAS_HEIGHT * 4) as usize];
        for y in 0..mark.height() {
            let source_start = (y * mark.width() * 4) as usize;
            let source_end = source_start + (mark.width() * 4) as usize;
            let destination_start = ((y * CANVAS_WIDTH + MARK_LEFT) * 4) as usize;
            let destination_end = destination_start + (mark.width() * 4) as usize;
            rgba[destination_start..destination_end]
                .copy_from_slice(&mark.rgba()[source_start..source_end]);
        }

        if let Self::Meter { fill_width, .. } = self {
            for y in METER_TOP..METER_TOP + METER_HEIGHT {
                for offset in 0..METER_WIDTH {
                    let alpha = meter_alpha(offset, y - METER_TOP, *fill_width);
                    let pixel = ((y * CANVAS_WIDTH + METER_LEFT + offset) * 4) as usize;
                    rgba[pixel..pixel + 4].copy_from_slice(&[255, 255, 255, alpha]);
                }
            }
        }

        Ok(tauri::image::Image::new_owned(
            rgba,
            CANVAS_WIDTH,
            CANVAS_HEIGHT,
        ))
    }
}

pub(crate) fn apply_to_tray<R: tauri::Runtime>(
    tray: &tauri::tray::TrayIcon<R>,
    visible: &MenuBarVisibleState,
) -> Result<(), &'static str> {
    let image = visible
        .rendered_icon()
        .map_err(|_| "menu-bar icon unavailable")?;
    let icon = image.try_into().map_err(|_| "menu-bar icon unavailable")?;
    let label = visible.label();

    tray.with_inner_tray_icon(move |inner| -> Result<(), &'static str> {
        #[cfg(target_os = "macos")]
        let applied = inner.set_icon_templated(Some(icon));
        // Linux status indicators have no template images.
        #[cfg(target_os = "linux")]
        let applied = inner.set_icon(Some(icon));
        applied.map_err(|_| "menu-bar icon unavailable")?;
        inner
            .set_tooltip(Some(&label))
            .map_err(|_| "menu-bar label unavailable")?;

        #[cfg(target_os = "macos")]
        {
            use objc2::MainThreadMarker;
            use objc2_app_kit::NSAccessibility;
            use objc2_foundation::NSString;

            let marker = MainThreadMarker::new().ok_or("menu-bar label unavailable")?;
            let status_item = inner.ns_status_item().ok_or("menu-bar label unavailable")?;
            let button = status_item
                .button(marker)
                .ok_or("menu-bar label unavailable")?;
            let accessibility_label = NSString::from_str(&label);
            button.setAccessibilityLabel(Some(&accessibility_label));
        }

        Ok(())
    })
    .map_err(|_| "menu-bar item unavailable")?
}

fn meter_alpha(offset: u32, y_offset: u32, fill_width: u32) -> u8 {
    if !pill_contains_pixel(METER_WIDTH, METER_HEIGHT, offset, y_offset) {
        return 0;
    }
    let fill_width = fill_width.min(METER_WIDTH);
    if !pill_contains_pixel(fill_width, METER_HEIGHT, offset, y_offset) {
        return TRACK_ALPHA;
    }
    u8::MAX
}

fn pill_contains_pixel(width: u32, height: u32, x: u32, y: u32) -> bool {
    if width == 0 || height == 0 || x >= width || y >= height {
        return false;
    }

    let width = f64::from(width);
    let height = f64::from(height);
    let pixel_x = f64::from(x) + 0.5;
    let pixel_y = f64::from(y) + 0.5;
    let radius_y = height / 2.0;

    if width >= height {
        let radius = radius_y;
        if pixel_x >= radius && pixel_x <= width - radius {
            return true;
        }
        let center_x = if pixel_x < radius {
            radius
        } else {
            width - radius
        };
        let distance_x = (pixel_x - center_x) / radius;
        let distance_y = (pixel_y - radius) / radius;
        return distance_x * distance_x + distance_y * distance_y <= 1.0;
    }

    let radius_x = width / 2.0;
    let distance_x = (pixel_x - radius_x) / radius_x;
    let distance_y = (pixel_y - radius_y) / radius_y;
    distance_x * distance_x + distance_y * distance_y <= 1.0
}

#[cfg(debug_assertions)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PhysicalFixtureMode {
    Unavailable,
    CurrentZero,
    CurrentThirtyFour,
    CurrentOneHundred,
    Sequence,
}

#[cfg(debug_assertions)]
#[derive(Clone, Debug)]
pub(crate) struct PhysicalMenuBarFixture {
    mode: PhysicalFixtureMode,
    sequence_index: std::sync::Arc<std::sync::Mutex<usize>>,
}

#[cfg(debug_assertions)]
impl PhysicalMenuBarFixture {
    pub(crate) fn from_environment(
        development_instance: bool,
    ) -> Result<Option<Self>, &'static str> {
        let Some(value) = std::env::var_os("TOUCHGRASS_MENU_BAR_FIXTURE") else {
            return Ok(None);
        };
        let value = value.to_str().ok_or("invalid menu-bar fixture value")?;
        Self::from_configured_value(value, development_instance)
    }

    fn from_configured_value(
        value: &str,
        development_instance: bool,
    ) -> Result<Option<Self>, &'static str> {
        if !development_instance {
            return Err("menu-bar fixture requires a development instance");
        }
        Self::from_value(value)
            .map(Some)
            .ok_or("invalid menu-bar fixture value")
    }

    fn from_value(value: &str) -> Option<Self> {
        let mode = match value {
            "unavailable" => PhysicalFixtureMode::Unavailable,
            "current-0" => PhysicalFixtureMode::CurrentZero,
            "current-34" => PhysicalFixtureMode::CurrentThirtyFour,
            "current-100" => PhysicalFixtureMode::CurrentOneHundred,
            "sequence" => PhysicalFixtureMode::Sequence,
            _ => return None,
        };
        Some(Self {
            mode,
            sequence_index: std::sync::Arc::new(std::sync::Mutex::new(0)),
        })
    }

    pub(crate) fn visible(&self) -> MenuBarVisibleState {
        match self.mode {
            PhysicalFixtureMode::Unavailable => MenuBarVisibleState::MarkOnly,
            PhysicalFixtureMode::CurrentZero => physical_meter(0.0),
            PhysicalFixtureMode::CurrentThirtyFour => physical_meter(34.0),
            PhysicalFixtureMode::CurrentOneHundred => physical_meter(100.0),
            PhysicalFixtureMode::Sequence => {
                let index = self
                    .sequence_index
                    .lock()
                    .map(|index| *index)
                    .unwrap_or_default();
                sequence_state(index)
            }
        }
    }

    pub(crate) fn advance(&self) -> Option<MenuBarVisibleState> {
        if self.mode != PhysicalFixtureMode::Sequence {
            return None;
        }
        let Ok(mut index) = self.sequence_index.lock() else {
            return None;
        };
        let previous = sequence_state(*index);
        *index = (*index + 1) % PHYSICAL_SEQUENCE_LENGTH;
        let next = sequence_state(*index);
        (next != previous).then_some(next)
    }
}

#[cfg(debug_assertions)]
const PHYSICAL_SEQUENCE_LENGTH: usize = 6;

#[cfg(debug_assertions)]
fn sequence_state(index: usize) -> MenuBarVisibleState {
    match index % PHYSICAL_SEQUENCE_LENGTH {
        0 | 5 => MenuBarVisibleState::MarkOnly,
        1 => physical_meter(8.0),
        2 => physical_meter(34.0),
        3 => physical_meter(67.0),
        4 => physical_meter(0.0),
        _ => unreachable!(),
    }
}

#[cfg(debug_assertions)]
fn physical_meter(remaining_percent: f64) -> MenuBarVisibleState {
    MenuBarVisibleState::from_headroom(OverallQuotaHeadroom::Calculated {
        remaining_percent,
        freshness: crate::quota_headroom::HeadroomFreshness::Current,
        completeness: crate::quota_headroom::HeadroomCompleteness::Complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota_headroom::{HeadroomCompleteness, HeadroomFreshness};

    fn calculated(
        remaining_percent: f64,
        freshness: HeadroomFreshness,
        completeness: HeadroomCompleteness,
    ) -> OverallQuotaHeadroom {
        OverallQuotaHeadroom::Calculated {
            remaining_percent,
            freshness,
            completeness,
        }
    }

    fn alpha(image: &tauri::image::Image<'_>, x: u32, y: u32) -> u8 {
        image.rgba()[((y * image.width() + x) * 4 + 3) as usize]
    }

    #[test]
    fn labels_are_exact_and_round_only_the_final_percentage() {
        assert_eq!(
            MenuBarVisibleState::from_headroom(OverallQuotaHeadroom::Unavailable).label(),
            "TouchGrassBar"
        );
        assert_eq!(
            MenuBarVisibleState::from_headroom(calculated(
                34.49,
                HeadroomFreshness::Current,
                HeadroomCompleteness::Complete,
            ))
            .label(),
            "TouchGrassBar — 34%"
        );
        assert_eq!(
            MenuBarVisibleState::from_headroom(calculated(
                34.5,
                HeadroomFreshness::Current,
                HeadroomCompleteness::Complete,
            ))
            .label(),
            "TouchGrassBar — 35%"
        );
    }

    #[test]
    fn unavailable_uses_the_current_compact_mark_without_a_meter() {
        let base = tauri::image::Image::from_bytes(COMPACT_APP_BAR_MARK).unwrap();
        let rendered = MenuBarVisibleState::MarkOnly.rendered_icon().unwrap();

        assert_eq!(rendered.width(), CANVAS_WIDTH);
        assert_eq!(rendered.height(), CANVAS_HEIGHT);
        for y in 0..base.height() {
            let base_start = (y * base.width() * 4) as usize;
            let base_end = base_start + (base.width() * 4) as usize;
            let rendered_start = ((y * rendered.width() + MARK_LEFT) * 4) as usize;
            let rendered_end = rendered_start + (base.width() * 4) as usize;
            assert_eq!(
                &rendered.rgba()[rendered_start..rendered_end],
                &base.rgba()[base_start..base_end],
                "the current compact app-bar mark pixels must stay intact"
            );
        }
        for y in base.height()..CANVAS_HEIGHT {
            assert!(
                (0..CANVAS_WIDTH).all(|x| alpha(&rendered, x, y) == 0),
                "unavailable headroom must not draw a meter"
            );
        }
    }

    #[test]
    fn used_display_shows_the_used_share() {
        let headroom = calculated(
            14.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        );
        let used = MenuBarVisibleState::from_headroom_as(headroom, true);
        assert_eq!(used.label(), "TouchGrassBar — 86%");
        assert_eq!(
            used,
            MenuBarVisibleState::Meter {
                fill_width: (0.86 * f64::from(METER_WIDTH)).round() as u32,
                rounded_percent: 86,
            }
        );
        assert_eq!(
            MenuBarVisibleState::from_headroom_as(headroom, false),
            MenuBarVisibleState::from_headroom(headroom)
        );
        assert_eq!(
            MenuBarVisibleState::from_headroom_as(OverallQuotaHeadroom::Unavailable, true),
            MenuBarVisibleState::MarkOnly
        );
    }

    #[test]
    fn zero_keeps_the_track_and_one_hundred_fills_it() {
        let empty = MenuBarVisibleState::from_headroom(calculated(
            0.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ))
        .rendered_icon()
        .unwrap();
        let full = MenuBarVisibleState::from_headroom(calculated(
            100.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ))
        .rendered_icon()
        .unwrap();

        let middle_y = METER_TOP + METER_HEIGHT / 2;
        for x in METER_LEFT..METER_LEFT + METER_WIDTH {
            assert_eq!(alpha(&empty, x, middle_y), TRACK_ALPHA);
            assert_eq!(alpha(&full, x, middle_y), u8::MAX);
        }
    }

    #[test]
    fn meter_is_large_at_menu_bar_scale() {
        let logical_width = f64::from(METER_WIDTH) * 18.0 / f64::from(CANVAS_HEIGHT);
        let logical_height = f64::from(METER_HEIGHT) * 18.0 / f64::from(CANVAS_HEIGHT);

        assert!(logical_width >= 18.5);
        assert!(logical_height >= 2.5);
        assert_eq!(METER_WIDTH * 12, METER_HEIGHT * 83);
    }

    #[test]
    fn meter_track_and_fill_are_rounded_pills() {
        let empty = MenuBarVisibleState::from_headroom(calculated(
            0.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ))
        .rendered_icon()
        .unwrap();
        let full = MenuBarVisibleState::from_headroom(calculated(
            100.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ))
        .rendered_icon()
        .unwrap();
        let half = MenuBarVisibleState::from_headroom(calculated(
            50.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ))
        .rendered_icon()
        .unwrap();
        let middle_y = METER_TOP + METER_HEIGHT / 2;
        let half_end = METER_LEFT + METER_WIDTH / 2 - 1;

        assert_eq!(alpha(&empty, METER_LEFT, METER_TOP), 0);
        assert_eq!(alpha(&full, METER_LEFT, METER_TOP), 0);
        assert_eq!(alpha(&full, METER_LEFT + METER_WIDTH - 1, METER_TOP), 0);
        assert_eq!(alpha(&empty, METER_LEFT, middle_y), TRACK_ALPHA);
        assert_eq!(alpha(&full, METER_LEFT, middle_y), u8::MAX);
        assert_eq!(alpha(&half, half_end, METER_TOP), TRACK_ALPHA);
        assert_eq!(alpha(&half, half_end, middle_y), u8::MAX);
    }

    #[test]
    fn freshness_and_completeness_do_not_change_the_continuous_meter() {
        let current = MenuBarVisibleState::from_headroom(calculated(
            50.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ));
        let stale = MenuBarVisibleState::from_headroom(calculated(
            50.0,
            HeadroomFreshness::Stale,
            HeadroomCompleteness::Complete,
        ));
        let incomplete = MenuBarVisibleState::from_headroom(calculated(
            50.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Incomplete,
        ));

        assert_eq!(current, stale);
        assert_eq!(current, incomplete);
    }

    #[test]
    fn every_nonzero_fill_is_continuous_for_all_data_quality_states() {
        for (remaining_percent, freshness, completeness) in [
            (
                0.2,
                HeadroomFreshness::Current,
                HeadroomCompleteness::Complete,
            ),
            (
                1.0,
                HeadroomFreshness::Stale,
                HeadroomCompleteness::Complete,
            ),
            (
                4.0,
                HeadroomFreshness::Current,
                HeadroomCompleteness::Incomplete,
            ),
            (
                50.0,
                HeadroomFreshness::Stale,
                HeadroomCompleteness::Incomplete,
            ),
        ] {
            let state = MenuBarVisibleState::from_headroom(calculated(
                remaining_percent,
                freshness,
                completeness,
            ));
            let rendered = state.rendered_icon().unwrap();
            let fill_width = ((remaining_percent / 100.0) * f64::from(METER_WIDTH)).round() as u32;
            assert!(fill_width > 0);
            let middle_y = METER_TOP + METER_HEIGHT / 2;
            assert!(
                (METER_LEFT..METER_LEFT + fill_width)
                    .all(|x| alpha(&rendered, x, middle_y) == u8::MAX),
                "the filled center row must not contain gaps"
            );
        }
    }

    #[test]
    fn template_alpha_is_legible_on_light_dark_retina_and_increase_contrast_fixtures() {
        let state = MenuBarVisibleState::from_headroom(calculated(
            50.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ));
        let rendered = state.rendered_icon().unwrap();
        let middle_y = METER_TOP + METER_HEIGHT / 2;
        let track_alpha =
            f64::from(alpha(&rendered, METER_LEFT + METER_WIDTH - 1, middle_y)) / 255.0;
        let fill_alpha = f64::from(alpha(&rendered, METER_LEFT, middle_y)) / 255.0;

        assert!(rendered.width() >= 18 * 2);
        assert!(rendered.height() >= 18 * 2);
        assert!(
            f64::from(METER_HEIGHT) * 36.0 / f64::from(rendered.height()) >= 2.0,
            "the meter must cover at least two pixels at Retina menu-bar scale"
        );
        for (background, template_tint) in [(1.0, 0.0), (0.0, 1.0)] {
            let track = template_tint * track_alpha + background * (1.0 - track_alpha);
            let fill = template_tint * fill_alpha + background * (1.0 - fill_alpha);
            assert!((fill - track).abs() >= 0.5);
        }
    }

    #[test]
    fn equal_visible_output_does_not_change_for_a_revision_only_difference() {
        let first = MenuBarVisibleState::from_headroom(calculated(
            34.0,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ));
        let next = MenuBarVisibleState::from_headroom(calculated(
            34.01,
            HeadroomFreshness::Current,
            HeadroomCompleteness::Complete,
        ));

        assert_eq!(first, next);
    }

    #[test]
    fn delivery_installs_once_and_skips_unchanged_or_old_revisions() {
        let initial = MenuBarPresentation {
            revision: 1,
            visible: MenuBarVisibleState::from_headroom(calculated(
                34.0,
                HeadroomFreshness::Current,
                HeadroomCompleteness::Complete,
            )),
        };
        let mut installs = 0;
        let mut delivery = MenuBarDelivery::install(initial.clone(), |_| {
            installs += 1;
            Ok::<(), ()>(())
        })
        .unwrap();

        let mut unchanged = initial.clone();
        unchanged.revision = 2;
        assert!(
            !delivery
                .accept(unchanged, |_| {
                    installs += 1;
                    Ok::<(), ()>(())
                })
                .unwrap()
        );
        assert!(
            !delivery
                .accept(initial, |_| {
                    installs += 1;
                    Ok::<(), ()>(())
                })
                .unwrap()
        );

        let quality_only_change = MenuBarPresentation {
            revision: 3,
            visible: MenuBarVisibleState::from_headroom(calculated(
                34.0,
                HeadroomFreshness::Stale,
                HeadroomCompleteness::Complete,
            )),
        };
        assert!(
            !delivery
                .accept(quality_only_change, |_| {
                    installs += 1;
                    Ok::<(), ()>(())
                })
                .unwrap()
        );

        let changed = MenuBarPresentation {
            revision: 4,
            visible: MenuBarVisibleState::from_headroom(calculated(
                35.0,
                HeadroomFreshness::Stale,
                HeadroomCompleteness::Complete,
            )),
        };
        assert!(
            delivery
                .accept(changed, |_| {
                    installs += 1;
                    Ok::<(), ()>(())
                })
                .unwrap()
        );
        assert_eq!(installs, 2);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn physical_fixture_values_are_closed_and_the_sequence_is_deterministic() {
        assert_eq!(
            PhysicalMenuBarFixture::from_configured_value("sequence", false).unwrap_err(),
            "menu-bar fixture requires a development instance"
        );
        assert!(PhysicalMenuBarFixture::from_configured_value("unknown", true).is_err());
        assert!(PhysicalMenuBarFixture::from_value("unknown").is_none());
        for value in [
            "unavailable",
            "current-0",
            "current-34",
            "current-100",
            "sequence",
        ] {
            assert!(PhysicalMenuBarFixture::from_value(value).is_some());
        }

        let fixture = PhysicalMenuBarFixture::from_value("sequence").unwrap();
        let mut labels = vec![fixture.visible().label()];
        for _ in 1..PHYSICAL_SEQUENCE_LENGTH {
            labels.push(fixture.advance().unwrap().label());
        }
        assert_eq!(
            labels,
            [
                "TouchGrassBar",
                "TouchGrassBar — 8%",
                "TouchGrassBar — 34%",
                "TouchGrassBar — 67%",
                "TouchGrassBar — 0%",
                "TouchGrassBar",
            ]
        );
        assert_eq!(fixture.advance(), None);
    }
}
