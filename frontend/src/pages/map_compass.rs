//! Heading "radar" for the "my location" dot: a translucent wedge inside the accuracy circle
//! that points where the phone is facing (as in QField), so the user can tell which trees are
//! in front of them. It turns with the device compass (`deviceorientationabsolute` on
//! Android, `webkitCompassHeading` on iOS) and falls back to the GPS course while walking.
//! Without a compass (a computer) the wedge stays hidden.
//!
//! The wedge is a Leaflet `divIcon` in its own pane, just below the accuracy circle. Each
//! compass event only rotates that element (a CSS transform), so following the phone at
//! sensor rate never redraws the map layers.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use js_sys::{Function, Promise, Reflect};
use serde_json::json;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::interop::leaflet::{self as L, Layer};
use crate::interop::to_js;

/// Pane of the wedge: above the tree points (markers, 600), below the dot and circle (650).
pub const PANE: &str = "heading";
pub const PANE_Z: &str = "640";

/// On-screen radius of the wedge: just inside the accuracy circle, kept readable when that
/// circle is tiny (zoomed out: then it may overflow it) or huge (a poor fix).
const INSET: f64 = 0.94;
const MIN_R_PX: f64 = 28.0;
const MAX_R_PX: f64 = 130.0;
/// Weight of each new reading in the smoothed heading (a low-pass filter against jitter).
const SMOOTHING: f64 = 0.3;
/// Below this speed (m/s) the GPS course is noise, not a direction.
const MIN_COURSE_SPEED: f64 = 0.8;

const CLASS: &str = "heading-cone";

/// Wedge of +-30 degrees pointing up (north before rotation), fading out towards its rim.
const SVG: &str = r##"<svg viewBox="-1 -1 2 2" aria-hidden="true"><defs><radialGradient id="heading-cone-g" gradientUnits="userSpaceOnUse" cx="0" cy="0" r="1"><stop offset="0" stop-color="#2563EB" stop-opacity=".6"/><stop offset=".7" stop-color="#3B82F6" stop-opacity=".28"/><stop offset="1" stop-color="#3B82F6" stop-opacity="0"/></radialGradient></defs><path d="M0 0 L-.5 -.866 A1 1 0 0 1 .5 -.866 Z" fill="url(#heading-cone-g)"/></svg>"##;

/// An orientation event name and its registered handler.
type Listener = (&'static str, Closure<dyn FnMut(JsValue)>);

/// Live compass state shared by the map and the orientation listener.
pub struct Compass {
    container: web_sys::HtmlElement,
    /// Smoothed heading in degrees, unwrapped (it may pass 360) so the CSS rotation never
    /// spins the long way round when crossing north.
    shown: Cell<Option<f64>>,
    /// The device compass answered at least once: the GPS course is then ignored.
    from_device: Cell<bool>,
    /// Latitude and accuracy (m) of the last fix, to size the wedge after a zoom.
    last_fix: Cell<Option<(f64, f64)>>,
    listener: RefCell<Option<Listener>>,
}

impl Compass {
    pub fn new(container: web_sys::HtmlElement) -> Rc<Self> {
        Rc::new(Self {
            container,
            shown: Cell::new(None),
            from_device: Cell::new(false),
            last_fix: Cell::new(None),
            listener: RefCell::new(None),
        })
    }

    /// Start listening to the device compass. Called from the "my location" click: iOS only
    /// grants motion access from inside a user gesture.
    pub fn start(self: &Rc<Self>) {
        self.stop();
        let Some(window) = web_sys::window() else { return };
        let ctor = Reflect::get(&window, &"DeviceOrientationEvent".into()).unwrap_or(JsValue::UNDEFINED);
        if ctor.is_undefined() {
            return; // no orientation sensors at all
        }
        let request = Reflect::get(&ctor, &"requestPermission".into())
            .ok()
            .and_then(|f| f.dyn_into::<Function>().ok());
        match request {
            // iOS 13+: ask first, listen once granted.
            Some(request) => {
                let Ok(promise) = request.call0(&ctor) else { return };
                let this = self.clone();
                let on_answer = Closure::<dyn FnMut(JsValue)>::new(move |answer: JsValue| {
                    if answer.as_string().as_deref() == Some("granted") {
                        this.listen();
                    }
                });
                let _ = promise.unchecked_into::<Promise>().then(&on_answer);
                on_answer.forget(); // called once by the promise
            }
            None => self.listen(),
        }
    }

    fn listen(self: &Rc<Self>) {
        let Some(window) = web_sys::window() else { return };
        // Android Chrome reports the north-referenced compass only on this event.
        let absolute_event = Reflect::has(&window, &"ondeviceorientationabsolute".into()).unwrap_or(false);
        let event = if absolute_event { "deviceorientationabsolute" } else { "deviceorientation" };
        let this = self.clone();
        let handler = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
            if let Some(heading) = device_heading(&e, absolute_event) {
                this.from_device.set(true);
                this.turn_to(heading + screen_angle());
            }
        });
        let _ = window.add_event_listener_with_callback(event, handler.as_ref().unchecked_ref());
        *self.listener.borrow_mut() = Some((event, handler));
    }

    /// Stop listening and forget the heading (the wedge is removed with the location layer).
    pub fn stop(&self) {
        if let Some((event, handler)) = self.listener.borrow_mut().take()
            && let Some(window) = web_sys::window()
        {
            let _ = window.remove_event_listener_with_callback(event, handler.as_ref().unchecked_ref());
        }
        self.shown.set(None);
        self.from_device.set(false);
        self.last_fix.set(None);
    }

    /// Add the wedge for a new fix to `layer` (cleared on every fix), sized for `zoom`.
    /// `gps_course` (degrees, m/s) steers it only while walking without a compass.
    pub fn add_wedge(&self, layer: &Layer, latlng: &JsValue, fix: (f64, f64), zoom: f64, gps_course: Option<(f64, f64)>) {
        self.last_fix.set(Some(fix));
        let icon = L::div_icon(&to_js(&json!({
            "className": "heading-cone-anchor",
            "iconSize": [0, 0],
            "iconAnchor": [0, 0],
            "html": format!(r#"<div class="{CLASS} is-hidden">{SVG}</div>"#),
        })));
        let opts = to_js(&json!({ "pane": PANE, "interactive": false, "keyboard": false }));
        let _ = Reflect::set(&opts, &"icon".into(), &icon);
        layer.add_child(&L::marker(latlng, &opts));

        if !self.from_device.get()
            && let Some((course, speed)) = gps_course
            && course.is_finite()
            && speed >= MIN_COURSE_SPEED
        {
            self.turn_to(course);
        }
        self.resize(zoom);
        self.render();
    }

    /// Size the wedge for `zoom` (its radius follows the accuracy circle on screen).
    pub fn resize(&self, zoom: f64) {
        if let Some(el) = self.element()
            && let Some((lat, accuracy)) = self.last_fix.get()
        {
            set_radius(&el, wedge_radius_px(accuracy, lat, zoom));
        }
    }

    fn turn_to(&self, heading: f64) {
        let next = match self.shown.get() {
            None => heading.rem_euclid(360.0),
            Some(prev) => prev + SMOOTHING * shortest_turn(prev, heading),
        };
        self.shown.set(Some(next));
        self.render();
    }

    fn render(&self) {
        let Some(el) = self.element() else { return };
        match self.shown.get() {
            Some(deg) => {
                let _ = el.style().set_property("transform", &format!("rotate({deg:.1}deg)"));
                let _ = el.class_list().remove_1("is-hidden");
            }
            None => {
                let _ = el.class_list().add_1("is-hidden");
            }
        }
    }

    fn element(&self) -> Option<web_sys::HtmlElement> {
        self.container
            .query_selector(&format!(".{CLASS}"))
            .ok()
            .flatten()
            .and_then(|e| e.dyn_into().ok())
    }
}

fn set_radius(el: &web_sys::HtmlElement, r: f64) {
    let _ = el.style().set_property("--r", &format!("{r:.0}px"));
}

/// Compass heading (degrees clockwise from north) of the top of the device, or `None` when
/// the event is not referenced to north (a relative-only sensor).
fn device_heading(e: &JsValue, absolute_event: bool) -> Option<f64> {
    let num = |k: &str| Reflect::get(e, &k.into()).ok().and_then(|v| v.as_f64());
    if let Some(h) = num("webkitCompassHeading") {
        return Some(h); // iOS: already clockwise from north
    }
    let absolute = absolute_event || Reflect::get(e, &"absolute".into()).ok().and_then(|v| v.as_bool()) == Some(true);
    let alpha = num("alpha")?;
    absolute.then(|| compass_heading(alpha, num("beta").unwrap_or(0.0), num("gamma").unwrap_or(0.0)))
}

/// Heading of the device's top edge from the W3C Euler angles (all in degrees). Flat on the
/// table this is `360 - alpha`; tilted towards the user it still follows where the phone
/// points, which plain `alpha` does not.
pub fn compass_heading(alpha: f64, beta: f64, gamma: f64) -> f64 {
    let (a, b, g) = (alpha.to_radians(), beta.to_radians(), gamma.to_radians());
    // Direction of the device's -z axis (out of the back) when upright, or of its +y axis
    // (the top edge) when flat: blend by tilt so neither pose is degenerate.
    let (sa, ca, sb, cb, sg, cg) = (a.sin(), a.cos(), b.sin(), b.cos(), g.sin(), g.cos());
    // Top edge (+y) in earth frame (east, north).
    let top = (-sa * cb, ca * cb);
    // Back (-z) in earth frame.
    let back = (-(ca * sg + sa * sb * cg), -(sa * sg - ca * sb * cg));
    let flat = cb.abs() * cg.abs(); // 1 when lying flat, 0 when upright
    let (e, n) = (top.0 * flat + back.0 * (1.0 - flat), top.1 * flat + back.1 * (1.0 - flat));
    if e == 0.0 && n == 0.0 {
        return (360.0 - alpha).rem_euclid(360.0);
    }
    (e.atan2(n) * 180.0 / PI).rem_euclid(360.0)
}

/// Rotation of the screen content (0, 90, 180, 270): the heading is of the device's top
/// edge, the wedge must follow the top of the screen.
fn screen_angle() -> f64 {
    let Some(window) = web_sys::window() else { return 0.0 };
    let from_screen = Reflect::get(&window, &"screen".into())
        .and_then(|s| Reflect::get(&s, &"orientation".into()))
        .and_then(|o| Reflect::get(&o, &"angle".into()))
        .ok()
        .and_then(|v| v.as_f64());
    from_screen
        .or_else(|| Reflect::get(&window, &"orientation".into()).ok().and_then(|v| v.as_f64()))
        .unwrap_or(0.0)
}

/// Signed turn in (-180, 180] from `from` to `to`.
fn shortest_turn(from: f64, to: f64) -> f64 {
    let d = (to - from).rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

/// The accuracy circle's radius on screen (Web Mercator, 256 px tiles), clamped.
fn wedge_radius_px(accuracy_m: f64, lat: f64, zoom: f64) -> f64 {
    let m_per_px = 40_075_016.686 * lat.to_radians().cos() / 2f64.powf(zoom + 8.0);
    (INSET * accuracy_m / m_per_px).clamp(MIN_R_PX, MAX_R_PX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_the_short_way() {
        assert_eq!(shortest_turn(350.0, 10.0), 20.0);
        assert_eq!(shortest_turn(10.0, 350.0), -20.0);
        assert_eq!(shortest_turn(0.0, 180.0), 180.0);
    }

    #[test]
    fn flat_device_heading_is_360_minus_alpha() {
        for alpha in [0.0, 45.0, 90.0, 200.0] {
            let h = compass_heading(alpha, 0.0, 0.0);
            assert!((h - (360.0 - alpha).rem_euclid(360.0)).abs() < 1e-6, "alpha {alpha}: {h}");
        }
    }

    #[test]
    fn upright_device_follows_alpha_too() {
        // Held upright facing the screen (beta 90): the back points where the top pointed.
        for alpha in [0.0, 90.0, 270.0] {
            let h = compass_heading(alpha, 90.0, 0.0);
            assert!(shortest_turn(h, (360.0 - alpha).rem_euclid(360.0)).abs() < 1e-6, "alpha {alpha}: {h}");
        }
    }

    #[test]
    fn wedge_radius_is_clamped() {
        assert_eq!(wedge_radius_px(1.0, 4.44, 14.0), MIN_R_PX);
        assert_eq!(wedge_radius_px(500.0, 4.44, 21.0), MAX_R_PX);
        // 12 m at zoom 19 (~0.3 m/px) is a ~40 px circle: the wedge stays inside it.
        let circle = 12.0 / (40_075_016.686 * 4.44f64.to_radians().cos() / 2f64.powf(27.0));
        let r = wedge_radius_px(12.0, 4.44, 19.0);
        assert!(r < circle && r > MIN_R_PX, "{r} vs {circle}");
    }
}
