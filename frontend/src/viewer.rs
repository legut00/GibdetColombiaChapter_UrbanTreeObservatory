//! Lightbox for illustrations: the image in the center over a dimmed page, one X to close,
//! and a click on the dimmed area also closes it, back where the user was. Zoom: mouse
//! wheel, or a click on the image (a second click zooms back out), and drag to move; on a
//! phone, pinch with two fingers and drag.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;

use crate::i18n::I18n;

const MIN_SCALE: f64 = 1.0;
const MAX_SCALE: f64 = 6.0;
/// Scale a click on the image jumps to.
const CLICK_SCALE: f64 = 2.5;
/// A press that moves less than this is a click, not a drag.
const CLICK_SLOP_PX: f64 = 6.0;

#[derive(Clone, Debug, PartialEq)]
pub struct ViewerItem {
    pub src: String,
    pub alt: String,
}

/// The open image, shared through context; `ImageViewer` renders it.
#[derive(Clone, Copy)]
pub struct Viewer(RwSignal<Option<ViewerItem>>);

impl Viewer {
    pub fn provide() {
        provide_context(Viewer(RwSignal::new(None)));
    }

    /// `None` outside the layout, where nothing opens.
    pub fn use_ctx() -> Option<Self> {
        use_context::<Viewer>()
    }

    pub fn open(self, item: ViewerItem) {
        self.0.set(Some(item));
    }
}

#[component]
pub fn ImageViewer() -> impl IntoView {
    let viewer = expect_context::<Viewer>();
    move || viewer.0.get().map(|item| view! { <Lightbox item viewer /> })
}

type Point = (f64, f64);

/// Two-finger pinch start: distance and midpoint of the fingers, scale and offset.
#[derive(Clone, Copy)]
struct Pinch {
    dist: f64,
    mid: Point,
    scale: f64,
    offset: Point,
}

#[derive(Default)]
struct Gesture {
    pointers: HashMap<i32, Point>,
    pinch: Option<Pinch>,
    /// Drag start: pointer position and offset.
    drag: Option<(Point, Point)>,
    down_at: Point,
    moved: bool,
}

#[component]
fn Lightbox(item: ViewerItem, viewer: Viewer) -> impl IntoView {
    let i = I18n::use_ctx();
    let close = move || viewer.0.set(None);
    let scale = RwSignal::new(1.0_f64);
    let offset = RwSignal::new((0.0_f64, 0.0_f64));
    let frame = NodeRef::<leptos::html::Div>::new();
    let gesture = Rc::new(RefCell::new(Gesture::default()));

    // Escape closes the lightbox only: listen on the document in the capture phase and stop
    // the event, so a modal underneath (listening on the window) stays open.
    let doc = web_sys::window().and_then(|w| w.document());
    let on_key = Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(move |ev: web_sys::KeyboardEvent| {
        if ev.key() == "Escape" {
            ev.stop_propagation();
            close();
        }
    });
    if let Some(d) = &doc {
        let _ = d.add_event_listener_with_callback_and_bool("keydown", on_key.as_ref().unchecked_ref(), true);
    }
    // Keep the page behind still while the image is open.
    let body = doc.as_ref().and_then(|d| d.body());
    let previous_overflow = body.as_ref().map(|b| b.style().get_property_value("overflow").unwrap_or_default());
    if let Some(b) = &body {
        let _ = b.style().set_property("overflow", "hidden");
    }
    let held = StoredValue::new_local(Some((doc, on_key, body, previous_overflow)));
    on_cleanup(move || {
        let Some((doc, on_key, body, previous)) = held.try_update_value(Option::take).flatten() else {
            return;
        };
        if let Some(d) = doc {
            let _ = d.remove_event_listener_with_callback_and_bool("keydown", on_key.as_ref().unchecked_ref(), true);
        }
        if let (Some(b), Some(p)) = (body, previous) {
            let _ = b.style().set_property("overflow", &p);
        }
    });

    let frame_size = move || {
        frame.get_untracked().map_or((0.0, 0.0), |el| {
            let r = el.get_bounding_client_rect();
            (r.width(), r.height())
        })
    };
    // Position relative to the frame's center, the image's transform origin.
    let rel = move |x: f64, y: f64| -> Point {
        frame.get_untracked().map_or((x, y), |el| {
            let r = el.get_bounding_client_rect();
            (x - r.left() - r.width() / 2.0, y - r.top() - r.height() / 2.0)
        })
    };
    // Set scale and offset, keeping the zoomed image covering the frame (no empty edges).
    let set_view = move |s: f64, t: Point| {
        let s = s.clamp(MIN_SCALE, MAX_SCALE);
        let (w, h) = frame_size();
        let (mx, my) = ((s - 1.0) * w / 2.0, (s - 1.0) * h / 2.0);
        scale.set(s);
        offset.set((t.0.clamp(-mx, mx), t.1.clamp(-my, my)));
    };
    // Zoom to `to`, keeping the point `p` (relative to the center) under the cursor/fingers.
    let zoom_at = move |p: Point, to: f64| {
        let s0 = scale.get_untracked();
        let s1 = to.clamp(MIN_SCALE, MAX_SCALE);
        let (tx, ty) = offset.get_untracked();
        let k = s1 / s0;
        set_view(s1, (p.0 - (p.0 - tx) * k, p.1 - (p.1 - ty) * k));
    };

    let g = gesture.clone();
    let on_down = move |ev: web_sys::PointerEvent| {
        ev.prevent_default();
        if let Some(t) = ev.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
            let _ = t.set_pointer_capture(ev.pointer_id());
        }
        let mut g = g.borrow_mut();
        let p = rel(ev.client_x() as f64, ev.client_y() as f64);
        g.pointers.insert(ev.pointer_id(), p);
        if g.pointers.len() == 1 {
            g.down_at = p;
            g.moved = false;
            g.drag = Some((p, offset.get_untracked()));
        } else if g.pointers.len() == 2 {
            let pts: Vec<_> = g.pointers.values().copied().collect();
            g.pinch = Some(Pinch {
                dist: dist(pts[0], pts[1]).max(1.0),
                mid: mid(pts[0], pts[1]),
                scale: scale.get_untracked(),
                offset: offset.get_untracked(),
            });
            g.drag = None;
            g.moved = true;
        }
    };
    let g = gesture.clone();
    let on_move = move |ev: web_sys::PointerEvent| {
        let mut g = g.borrow_mut();
        if !g.pointers.contains_key(&ev.pointer_id()) {
            return;
        }
        let p = rel(ev.client_x() as f64, ev.client_y() as f64);
        g.pointers.insert(ev.pointer_id(), p);
        if dist(p, g.down_at) > CLICK_SLOP_PX {
            g.moved = true;
        }
        if let Some(Pinch { dist: d0, mid: m0, scale: s0, offset: t0 }) = g.pinch {
            let pts: Vec<_> = g.pointers.values().copied().collect();
            if pts.len() >= 2 {
                let m = mid(pts[0], pts[1]);
                let s1 = (s0 * dist(pts[0], pts[1]) / d0).clamp(MIN_SCALE, MAX_SCALE);
                let k = s1 / s0;
                set_view(s1, (m.0 - (m0.0 - t0.0) * k, m.1 - (m0.1 - t0.1) * k));
            }
        } else if let Some((start, t0)) = g.drag
            && scale.get_untracked() > MIN_SCALE
        {
            set_view(scale.get_untracked(), (t0.0 + p.0 - start.0, t0.1 + p.1 - start.1));
        }
    };
    let g = gesture.clone();
    let on_up = move |ev: web_sys::PointerEvent| {
        let mut g = g.borrow_mut();
        let p = rel(ev.client_x() as f64, ev.client_y() as f64);
        let single_click = g.pointers.len() == 1 && !g.moved && ev.type_() == "pointerup";
        g.pointers.remove(&ev.pointer_id());
        if g.pointers.len() < 2 {
            g.pinch = None;
        }
        if let Some(q) = g.pointers.values().next().copied() {
            g.drag = Some((q, offset.get_untracked())); // one finger left: keep dragging from here
        }
        drop(g);
        // A click on the image zooms in there; a click on a zoomed image zooms back out.
        if single_click {
            let to = if scale.get_untracked() > MIN_SCALE { MIN_SCALE } else { CLICK_SCALE };
            zoom_at(p, to);
        }
    };
    let on_wheel = move |ev: web_sys::WheelEvent| {
        ev.prevent_default();
        let p = rel(ev.client_x() as f64, ev.client_y() as f64);
        let factor = (-ev.delta_y() * if ev.delta_mode() == 1 { 0.05 } else { 0.0015 }).exp();
        zoom_at(p, scale.get_untracked() * factor);
    };

    let transform = move || {
        let (tx, ty) = offset.get();
        format!("transform: translate({tx}px, {ty}px) scale({}); transform-origin: center", scale.get())
    };
    let cursor = move || if scale.get() > MIN_SCALE { "cursor-grab" } else { "cursor-zoom-in" };

    view! {
        // A click on the dimmed area (the backdrop itself, not the image) closes.
        <div class="fixed inset-0 z-[3000] bg-black/60 flex items-center justify-center p-4 sm:p-8"
            role="dialog" aria-modal="true" aria-label=item.alt.clone()
            on:click=move |ev| {
                if ev.target() == ev.current_target() {
                    close();
                }
            }>
            <button class="absolute top-3 right-3 h-10 w-10 flex items-center justify-center rounded-full bg-white/90 hover:bg-white text-gray-900 text-xl leading-none shadow"
                title=move || i.t("Cerrar", "Close") aria-label=move || i.t("Cerrar", "Close")
                on:click=move |_| close()>
                "✕"
            </button>
            // The plate on the catalog's paper color (own plates have a transparent background).
            <div node_ref=frame class=move || format!("relative overflow-hidden rounded-lg shadow-2xl select-none {}", cursor())
                style="touch-action: none; background: #F8F1E1"
                on:pointerdown=on_down on:pointermove=on_move on:pointerup=on_up.clone() on:pointercancel=on_up
                on:wheel=on_wheel>
                <img src=item.src.clone() alt=item.alt.clone() draggable="false"
                    class="block max-h-[85vh] max-w-[92vw] sm:max-w-[85vw] object-contain will-change-transform"
                    style=transform />
            </div>
        </div>
    }
}

fn dist(a: Point, b: Point) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn mid(a: Point, b: Point) -> Point {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}
