//! Map page: Leaflet map with zoom-dependent layers (comunas < 17, barrios 17-18,
//! tree points >= 19) and a side panel with statistics. Clicking a tree point replaces the
//! statistics with that tree's sheet (`tree_panel::TreePanel`) and highlights the point.
//! The toolbar at the bottom (`map_tools`) queries trees by filters and area of interest;
//! this page draws its area, the polygon being drawn and the matching trees.
//!
//! KNOWN ISSUES (inherited behaviour, kept until decided; marked `KNOWN ISSUE:` below):
//!
//! Barrios (zoom 17-18) and tree points (zoom >= 19) are loaded for the visible area only,
//! once per `moveend` (Leaflet also fires it after every zoom). Barrios are kept once drawn;
//! points are replaced on every move and stale responses are dropped.
//!  - panel fallbacks use JS `||`, so missing stats show hardcoded city-wide numbers. Tree
//!    count, species count, average height, carbon stock and intercepted rain come from
//!    `/places/*/statistics/`; the tree-per-capita index is still a placeholder.
//!  - no cleanup of the Leaflet map / listeners when leaving the route.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use futures::future::try_join_all;
use js_sys::{Object, Reflect};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::auth::Auth;
use crate::api::{API_BASE, console_error, fmt_thousands, get_json, js_or, js_string, truthy};
use crate::i18n::{I18n, Lang, pick};
use crate::interop::leaflet::{self as L, LMap, Layer};
use crate::interop::{to_js, when_connected};

use super::map_compass::{self, Compass};
use super::map_edit::{self, Crosshair, Edit, EditCtx, EditPanel, PlacingBar};
use super::map_tools::{MapToolbar, PANEL_ID, QueryResult, ToolSignals, Zone};
use super::tree_panel::{TreePanel, TreeRecord};
use crate::workspace::Workspace;

#[derive(Clone)]
struct Region {
    name: String,
    statistics: Value,
}

/// Tree point styles: normal and selected (larger, light green, drawn on top).
const POINT_STYLE: &str = r##"{"radius": 5, "color": "#000000", "weight": 1, "fillColor": "#006400", "fillOpacity": 0.6}"##;
const SELECTED_STYLE: &str = r##"{"color": "#14532D", "weight": 2, "fillColor": "#4ADE80", "fillOpacity": 1}"##;
const SELECTED_RADIUS: f64 = 12.0;
/// The point under the field editor's crosshair (larger, red ring); it is not selected.
const HOVER_STYLE: &str = r##"{"color": "#B91C1C", "weight": 3, "fillColor": "#006400", "fillOpacity": 0.9}"##;
const HOVER_RADIUS: f64 = 9.0;
/// How close (px) the crosshair's center must be to a point to highlight it.
const HOVER_REACH_PX: f64 = 8.0;

/// The highlighted point (record id + its Leaflet marker). Local storage: `Layer` is a JS
/// object and not `Send`.
type Highlight = StoredValue<Option<(i64, Layer)>, LocalStorage>;

fn style(json_str: &str) -> JsValue {
    to_js(&serde_json::from_str::<Value>(json_str).unwrap_or_default())
}

fn highlight(h: Highlight, id: i64, marker: &Layer) {
    unhighlight(h);
    marker.set_style(&style(SELECTED_STYLE));
    marker.set_radius(SELECTED_RADIUS);
    marker.bring_to_front();
    h.set_value(Some((id, marker.clone())));
}

/// A yellow mark (ring and fill) per pending change; mine and others' alike.
const PENDING_STYLE: &str = r##"{"pane": "pending", "interactive": false, "radius": 7, "color": "#92400E", "weight": 2, "fillColor": "#FBBF24", "fillOpacity": 1}"##;

fn draw_pending(st: &MapState, rows: &[Value]) {
    st.pending_layer.clear_layers();
    for p in rows {
        if let (Some(lat), Some(lon)) = (p["lat"].as_f64(), p["lon"].as_f64()) {
            L::circle_marker(&L::lat_lng(lat, lon), &style(PENDING_STYLE)).add_to(&st.pending_layer);
        }
    }
}

fn unhighlight(h: Highlight) {
    if let Some((_, m)) = h.try_update_value(Option::take).flatten() {
        m.set_style(&style(POINT_STYLE));
        m.set_radius(5.0);
    }
}

// ---------------------------------------------------------------------------
// Tree statistics (count, species, average height) per comuna / barrio
// ---------------------------------------------------------------------------

const OVERVIEW: &str = "Ibagué Overview";

/// Initial view (the urban area), also the target of the "home" button.
const HOME_CENTER: [f64; 2] = [4.4389, -75.2322];
const HOME_ZOOM: f64 = 14.0;
/// The last view (center and zoom), kept in the browser so changing page, or reloading,
/// opens the map where the user was working. Only the home button goes back to the city.
const VIEW_KEY: &str = "uto.map.view";

fn saved_view() -> Option<([f64; 2], f64)> {
    let raw = web_sys::window()?.local_storage().ok()??.get_item(VIEW_KEY).ok()??;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let (lat, lng, zoom) = (v["lat"].as_f64()?, v["lng"].as_f64()?, v["zoom"].as_f64()?);
    let ok = lat.abs() <= 90.0 && lng.abs() <= 180.0 && (1.0..=23.0).contains(&zoom);
    ok.then_some(([lat, lng], zoom))
}

fn save_view(map: &LMap) {
    // Leaving the page shrinks the container to nothing and Leaflet ends one more "move"
    // with a meaningless center: keep the view the user had.
    let c = map.get_container();
    if !c.is_connected() || c.client_width() == 0 || c.client_height() == 0 {
        return;
    }
    let (lat, lng) = center_of(map);
    let v = json!({ "lat": lat, "lng": lng, "zoom": map.get_zoom() });
    if let Some(store) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = store.set_item(VIEW_KEY, &v.to_string());
    }
}
/// Pause after the last move before the barrios and tree points of the view are loaded.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(250);
/// Zoom the map opens at on a tree sent by the inventory (tree points from zoom 19).
const FOCUS_ZOOM: f64 = 20.0;
/// Zoom of a precise location fix: the tree points are drawn from zoom 19.
const LOCATE_ZOOM: f64 = 19.0;
/// A fix within this many metres (GPS) is precise enough to zoom in to the trees. A
/// computer without GPS estimates its position from the network (Wi-Fi or IP), often
/// kilometres away: then the map only shows the area where the user may be.
const PRECISE_M: f64 = 100.0;

/// How far the map went to the user: not yet, to an approximate area, to a precise fix.
#[derive(Clone, Copy, PartialEq)]
enum Centered {
    No,
    Approximate,
    Precise,
}

/// The "my location" button: off, waiting for the first fix, following the user, or a
/// geolocation error code (0 unsupported, 1 denied, 2 unavailable, 3 timeout).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Locate {
    Off,
    Searching,
    On,
    Error(u8),
}

fn locate_error_text(code: u8, lang: Lang) -> &'static str {
    match code {
        0 => pick(
            lang,
            "Este navegador no puede dar la ubicación.",
            "This browser cannot provide a location.",
        ),
        1 => pick(
            lang,
            "No hay permiso para usar tu ubicación: actívalo en el navegador (la página debe abrirse con https).",
            "Location permission denied: allow it in the browser (the page must be opened with https).",
        ),
        3 => pick(
            lang,
            "La ubicación tardó demasiado; intenta de nuevo.",
            "Finding your location took too long; try again.",
        ),
        _ => pick(
            lang,
            "No se pudo obtener tu ubicación.",
            "Your location is not available.",
        ),
    }
}

/// API entry -> the panel's `statistics` shape. `healthIndex` keeps its previous
/// placeholder (`fallback_health`); the rest is computed by the backend.
/// API entry -> the panel's `statistics` shape. `healthIndex` keeps its previous
/// placeholder (`fallback_health`); the rest is computed by the backend.
fn panel_stats(s: &Value, fallback_health: Value) -> Value {
    json!({
        "totalTrees": fmt_thousands(s["total_trees"].as_i64().unwrap_or(0)),
        "speciesCount": s["species_count"].as_i64().unwrap_or(0).to_string(),
        "avgHeight": s["avg_height_m"].as_f64().map(|h| format!("{h:.2}")).unwrap_or_else(|| "N/A".into()),
        "healthIndex": fallback_health,
        "carbonStock": s["carbon_t"].as_f64().map(fmt_amount).unwrap_or_else(|| "N/A".into()),
        "rainInterception": s["rain_interception_m3"].as_f64().map(fmt_amount).unwrap_or_else(|| "N/A".into()),
    })
}

/// Thousands separator for large amounts, one decimal below 100 (a barrio's few t C).
fn fmt_amount(v: f64) -> String {
    if v.abs() < 100.0 {
        format!("{v:.1}")
    } else {
        fmt_thousands(v.round() as i64)
    }
}

/// Panel statistics when a region has none.
fn missing_stats() -> Value {
    json!({ "totalTrees": "N/A", "speciesCount": "N/A", "avgHeight": "N/A", "healthIndex": "N/A",
            "carbonStock": "N/A", "rainInterception": "N/A" })
}

/// `{id: panel statistics}` + city-wide totals from `/places/<kind>/statistics/`.
/// Failures are logged and leave the map without counts (labels then read "N/A").
async fn load_statistics(kind: &str) -> (HashMap<i64, Value>, Option<Value>) {
    let url = format!("{API_BASE}/api/v1/places/{kind}/statistics/");
    match get_json(&url).await {
        Ok(data) => {
            let by_id = data["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| Some((r["id"].as_i64()?, panel_stats(r, json!("N/A")))))
                .collect();
            (by_id, data.get("overall").cloned())
        }
        Err(e) => {
            console_error(&format!("Error loading {kind} statistics:"), &e);
            (HashMap::new(), None)
        }
    }
}

/// `"8.14" + "m"` -> `"8.14 m"`; `"N/A"` stays without a unit (and is shown as "N/D" in
/// Spanish).
fn with_unit(l: Lang, value: String, unit: &str) -> String {
    if value == "N/A" { na(l, value) } else { format!("{value} {unit}") }
}

/// The panel keeps "N/A" as its "no data" marker; this is how it reads on screen.
fn na(l: Lang, value: String) -> String {
    if value == "N/A" { pick(l, "N/D", "N/A").into() } else { value }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Manually tuned label positions per comuna id.
fn comuna_coords(id: i64) -> Option<(f64, f64)> {
    match id {
        1 => Some((4.444155773015618, -75.23969864493603)),
        3 => Some((4.44314777205183, -75.2229990060045)),
        5 => Some((4.4414122157367455, -75.19866063473717)),
        6 => Some((4.448946582667143, -75.19216298371211)),
        7 => Some((4.447054612850441, -75.15486397564855)),
        8 => Some((4.439440632646043, -75.17641129077383)),
        9 => Some((4.43193067187494, -75.1956365655411)),
        11 => Some((4.428197280276076, -75.2300237422717)),
        12 => Some((4.429748394627603, -75.24106640852413)),
        _ => None,
    }
}

/// Leaflet objects shared by the map callbacks.
struct MapState {
    map: LMap,
    shown_labels: RefCell<HashSet<String>>,
    point_layer: Layer,
    locality_layer: Layer,
    neighborhood_layer: Layer,
    locality_labels: Layer,
    neighborhood_labels: Layer,
    /// Barrios already drawn (sent as `exclude` so their geometry is not downloaded again).
    loaded_neighborhoods: RefCell<HashSet<i64>>,
    /// Sequence number of the latest point request; older responses are ignored.
    point_seq: Cell<u64>,
    selected_region: RwSignal<Region>,
    selected_tree: RwSignal<Option<TreeRecord>>,
    highlight: Highlight,
    tools: ToolSignals,
    /// Area of interest, polygon being drawn (pane `zone`) and query result (pane `results`,
    /// drawn on a canvas: up to 20,000 points).
    zone_layer: Layer,
    draft_layer: Layer,
    result_layer: Layer,
    result_renderer: JsValue,
    /// The query result's `(id, lat, lon)` and dot radius (px): its dots are drawn on a
    /// non-interactive canvas, so a click is matched to them here (`pick_result`).
    result_points: RefCell<Vec<(i64, f64, f64)>>,
    result_radius: Cell<f64>,
    /// City-wide panel statistics, restored by the "home" button.
    home_stats: RefCell<Option<Value>>,
    /// The user's position (pane `location`) and the state of the "my location" button.
    location_layer: Layer,
    locate: RwSignal<Locate>,
    /// The map moves to the first fix and to the first precise one; then the dot follows
    /// the user without moving the map.
    centered_on_user: Cell<Centered>,
    /// Direction the phone faces, drawn as a wedge inside the accuracy circle.
    compass: Rc<Compass>,
    /// The tree point just clicked: if folding / unfolding the panel hides it, the map
    /// pans just enough to show it again.
    reveal: Rc<RefCell<Option<JsValue>>>,
    /// The tree points drawn now, `(id, lat, lon, marker)`, for the crosshair highlight.
    point_markers: RefCell<Vec<(i64, f64, f64, Layer)>>,
    /// The point highlighted by the crosshair (not the selected one) and whether the
    /// crosshair is shown (field editors). An update is pending until the next frame.
    hover: RefCell<Option<(i64, Layer)>>,
    crosshair_on: Cell<bool>,
    hover_pending: Cell<bool>,
    /// The mouse is over a tree point (desktop): its highlight wins over the crosshair's.
    mouse_hover: Cell<bool>,
    /// Field editing: its marks on the map and the map's center (where the crosshair is).
    edit_layer: Layer,
    edit: EditCtx,
    /// The team's changes waiting for approval (pane `pending`, yellow, not clickable).
    pending_layer: Layer,
}

#[component]
pub fn MapPage() -> impl IntoView {
    let selected_region = RwSignal::new(Region {
        name: OVERVIEW.into(),
        statistics: json!({ "totalTrees": 0, "speciesCount": 0, "avgHeight": 0, "healthIndex": 0 }),
    });
    // The open tree outlives the page: back from another page, its sheet is still open.
    let workspace = Workspace::use_ctx();
    let selected_tree = workspace.map_tree;
    let highlight: Highlight = StoredValue::new_local(None);
    let tools = ToolSignals::new();
    // The Leaflet side, once created (for the Effects that draw the toolbar's state).
    let map_state: StoredValue<Option<Rc<MapState>>, LocalStorage> = StoredValue::new_local(None);
    let map_ready = RwSignal::new(false);
    let locate = RwSignal::new(Locate::Off);
    let auth = Auth::use_ctx();
    let edit = EditCtx::provide();
    // A location error is shown for a few seconds.
    Effect::new(move |_| {
        if let Locate::Error(code) = locate.get() {
            set_timeout(
                move || {
                    locate.try_update(|l| {
                        if *l == Locate::Error(code) {
                            *l = Locate::Off;
                        }
                    });
                },
                std::time::Duration::from_secs(8),
            );
        }
    });

    // Closing the tree sheet (or clicking a region) un-highlights the point.
    Effect::new(move |_| {
        if selected_tree.with(Option::is_none) {
            unhighlight(highlight);
        }
    });

    // On client-side navigation leptos_router builds the route view asynchronously, so an
    // Effect can run before `<div id="map">` is attached to the document. Wait for the
    // NodeRef, then for the element to be connected, before creating the Leaflet map.
    let map_ref = NodeRef::<leptos::html::Div>::new();
    // The panel can be folded to give the map the room: a strip on a wide screen, a bar
    // below the map on a phone (where it starts folded). Picking a tree unfolds it; the
    // map keeps its view (see `watch_resize`).
    let panel_open = RwSignal::new(!is_narrow());
    Effect::new(move |_| {
        if selected_tree.with(Option::is_some) {
            panel_open.set(true);
        }
    });
    Effect::new(move |_| {
        if let Some(el) = map_ref.get() {
            let container: web_sys::HtmlElement = el.into();
            let c = container.clone();
            when_connected(container, move || {
                // The inventory's mini map may have sent a tree to show.
                let focus = workspace.map_focus.try_update(Option::take).flatten();
                if let Some(st) = init_map(&c, selected_region, selected_tree, highlight, tools, locate, edit) {
                    if let Some((id, lat, lon)) = focus {
                        // Its `moveend` saves this view and loads the points around the tree.
                        st.map.set_view(&L::lat_lng(lat, lon), FOCUS_ZOOM);
                        open_focus(st.clone(), id, lat, lon);
                    }
                    map_state.try_update_value(|s| *s = Some(st));
                    map_ready.try_set(true);
                }
            });
        }
    });

    // Draw the toolbar's state. Each Effect also tracks `map_ready`, so what was set before
    // the map existed is drawn once it does.
    let with_map = move |f: &dyn Fn(&MapState)| {
        if map_ready.get() {
            map_state.with_value(|s| {
                if let Some(s) = s {
                    f(s);
                }
            });
        }
    };
    Effect::new(move |_| {
        let zone = tools.zone.get();
        with_map(&|st| draw_zone(st, zone.as_ref()));
    });
    Effect::new(move |_| {
        let draft = tools.draft.get();
        with_map(&|st| draw_draft(st, draft.as_deref()));
    });
    Effect::new(move |_| {
        let result = tools.result.get();
        with_map(&|st| draw_result(st, result.as_ref()));
    });

    // The crosshair is for everyone (`crosshair_on` starts on); field editing (its marks,
    // where the map goes) only for field editors.
    Effect::new(move |_| {
        if !auth.can_edit_in_field() {
            edit.edit.set(Edit::Off);
        }
    });
    Effect::new(move |_| {
        let e = edit.edit.get();
        let c = edit.center.get();
        with_map(&|st| map_edit::draw_overlay(&st.edit_layer, &e, c));
    });
    // The team's changes waiting for approval (field editors only): loaded with the map,
    // again after each change sent and whenever the editor closes.
    Effect::new(move |_| {
        let can = auth.can_edit_in_field();
        let idle = edit.edit.with(|e| matches!(e, Edit::Off | Edit::Sent(_)));
        if !can {
            edit.open.set(Vec::new());
        } else if idle {
            let open = edit.open;
            spawn_local(async move {
                let rows = map_edit::fetch_open(auth).await;
                open.try_set(rows);
            });
        }
    });
    Effect::new(move |_| {
        let rows = edit.open.get();
        with_map(&|st| draw_pending(st, &rows));
    });
    // Reports ("My submissions") asked to show one of them here, and maybe change it.
    Effect::new(move |_| {
        if !(map_ready.get() && auth.ready.get()) {
            return;
        }
        let Some(asked) = map_edit::take_map_request() else { return };
        map_state.with_value(|s| {
            if let Some(st) = s {
                st.map.set_view(&L::lat_lng(asked.lat, asked.lon), st.map.get_zoom().max(20.0));
            }
        });
        if asked.change && auth.can_edit_in_field() {
            map_edit::open_proposal(auth, edit.edit, asked.id, None);
        }
    });
    Effect::new(move |prev: Option<Edit>| {
        let e = edit.edit.get();
        let changed_kind = prev.as_ref().map(std::mem::discriminant) != Some(std::mem::discriminant(&e));
        if changed_kind {
            match &e {
                // Moving a tree: start from where it is (or the location already chosen).
                Edit::Place(d) if d.tree.is_some() => {
                    let (lat, lon) = d.at.or(d.tree.as_ref().map(|p| (p.lat, p.lon))).unwrap_or_default();
                    map_state.with_value(|s| {
                        if let Some(st) = s {
                            st.map.set_view(&L::lat_lng(lat, lon), st.map.get_zoom().max(20.0));
                        }
                    });
                    if is_narrow() {
                        panel_open.set(false);
                    }
                }
                Edit::Place(_) => {
                    map_state.with_value(|s| {
                        if let Some(st) = s {
                            if st.map.get_zoom() < 19.0 {
                                st.map.set_view(&st.map.get_center(), 19.0);
                            }
                        }
                    });
                    if is_narrow() {
                        panel_open.set(false);
                    }
                }
                Edit::Form(_) | Edit::Sent(_) => panel_open.set(true),
                Edit::Off => {}
            }
        }
        e
    });
    // After unselecting, the point under the crosshair gets its highlight back.
    Effect::new(move |_| {
        if selected_tree.with(Option::is_none) {
            with_map(&|st| {
                st.hover.borrow_mut().take();
                update_hover(st);
            });
        }
    });

    let i = I18n::use_ctx();
    let on_map = move |f: fn(&MapState)| {
        map_state.with_value(|s| {
            if let Some(s) = s {
                f(s);
            }
        });
    };
    let name = move || {
        let n = selected_region.with(|r| js_or(&json!(r.name), OVERVIEW));
        if n == OVERVIEW { i.t("Resumen de Ibagué", "Ibagué Overview").to_string() } else { n }
    };
    let stat = move |k: &'static str, fb: &'static str| {
        move || na(i.lang(), selected_region.with(|r| js_or(&r.statistics[k], fb)))
    };

    // Name in the folded panel's bar: the tree, or the region.
    let panel_title = move || {
        selected_tree
            .with(|t| t.as_ref().map(|t| t.common_name.clone().unwrap_or_else(|| t.scientific_name.clone())))
            .unwrap_or_else(name)
    };
    let toggle_label = move || {
        if panel_open.get() { i.t("Ocultar panel", "Hide panel") } else { i.t("Mostrar panel", "Show panel") }
    };

    // Region / city summary, shown while no tree is selected.
    let summary = move || {
        view! {
            <div class="grid grid-cols-1 gap-6">
                <div>
                    <h2 class="text-2xl font-bold text-gray-800 mb-4">{name}</h2>
                    <div class="space-y-4">
                        <h3 class="text-lg font-semibold text-gray-700">{move || i.t("Estadísticas de árboles", "Tree Statistics")}</h3>
                        <div class="grid grid-cols-2 gap-x-8 gap-y-4">
                            <div>
                                <p class="text-2xl font-bold text-green-700">{stat("totalTrees", "101,283")}</p>
                                <p class="text-sm text-gray-600">{move || i.t("Total de árboles", "Total Trees")}</p>
                            </div>
                            <div>
                                <p class="text-2xl font-bold text-green-700">{stat("speciesCount", "407")}</p>
                                <p class="text-sm text-gray-600">{move || i.t("Número de especies", "Species Count")}</p>
                            </div>
                            <div>
                                <p class="text-2xl font-bold text-green-700">{move || with_unit(i.lang(), stat("avgHeight", "17.30")(), "m")}</p>
                                <p class="text-sm text-gray-600">{move || i.t("Altura promedio", "Average Height")}</p>
                            </div>
                            <div>
                                <p class="text-2xl font-bold text-green-700">{stat("healthIndex", "0.18")}</p>
                                <p class="text-sm text-gray-600">{move || i.t("Índice de árboles por habitante", "Tree-per-capita index")}</p>
                            </div>
                        </div>
                    </div>
                </div>
                <div>
                    <h3 class="text-lg font-semibold text-gray-700 mb-4">{move || i.t("Servicios ecosistémicos", "Ecosystem Services")}</h3>
                    <div class="space-y-4">
                        <div>
                            <p class="text-2xl font-bold text-green-700">{move || with_unit(i.lang(), stat("carbonStock", "N/A")(), "t C")}</p>
                            <p class="text-sm text-gray-600">{move || i.t("Carbono almacenado", "Stored carbon")}</p>
                        </div>
                        <div>
                            <p class="text-2xl font-bold text-green-700">{move || with_unit(i.lang(), stat("rainInterception", "N/A")(), i.t("m³/año", "m³/year"))}</p>
                            <p class="text-sm text-gray-600">{move || i.t("Lluvia interceptada", "Intercepted rain")}</p>
                        </div>
                        <p class="text-xs text-gray-400">{move || i.t(
                            "Carbono: acumulado en la vida de los árboles. Lluvia: cota inferior (lo que retienen las copas, sin la evaporación durante el aguacero).",
                            "Carbon: accumulated over the trees' lives. Rain: lower bound (what the crowns hold, without evaporation during the storm).",
                        )}</p>
                    </div>
                </div>
            </div>
        }
    };

    view! {
        <div style="display: block; width: 100%; height: 100%;">
            // Phone: the map on top, the panel below it; wider screens: side by side.
            <div class="flex h-full flex-col md:flex-row gap-2 md:gap-4">
                <div class=move || {
                    if panel_open.get() && edit.edit.with(Edit::in_panel) {
                        // The record editor needs more room: wider, and most of the phone's height.
                        "order-2 md:order-1 flex max-h-[70%] md:max-h-none w-full md:w-[22rem] shrink-0 flex-col gap-2 rounded-lg border border-gray-200 bg-white p-3 md:p-4 shadow-lg"
                    } else if panel_open.get() {
                        "order-2 md:order-1 flex max-h-[50%] md:max-h-none w-full md:w-[16rem] shrink-0 flex-col gap-2 rounded-lg border border-gray-200 bg-white p-3 md:p-4 shadow-lg"
                    } else {
                        "order-2 md:order-1 flex w-full md:w-12 shrink-0 flex-col rounded-lg border border-gray-200 bg-white px-3 py-2 md:p-2 shadow-lg"
                    }
                }>
                    <button
                        type="button"
                        class="flex w-full items-center justify-between gap-2 rounded text-gray-600 hover:text-gray-900"
                        title=toggle_label
                        aria-label=toggle_label
                        aria-expanded=move || panel_open.get().to_string()
                        on:click=move |_| panel_open.update(|o| *o = !*o)
                    >
                        <span class="md:hidden truncate font-semibold text-gray-800">{panel_title}</span>
                        <span class="md:hidden shrink-0">{move || if panel_open.get() { "▼" } else { "▲" }}</span>
                        <span class="hidden md:block w-full text-right text-lg leading-none">{move || if panel_open.get() { "«" } else { "»" }}</span>
                    </button>
                    <div class=move || if panel_open.get() { "min-h-0 flex-1 overflow-y-auto" } else { "hidden" }>
                        {move || match (edit.edit.with(Edit::in_panel), selected_tree.get()) {
                            (true, _) => view! { <EditPanel /> }.into_any(),
                            (false, Some(tree)) => view! {
                                <TreePanel tree on_close=Callback::new(move |_| selected_tree.set(None)) />
                            }
                            .into_any(),
                            (false, None) => summary().into_any(),
                        }}
                    </div>
                </div>
                <div class="relative order-1 md:order-2 min-h-0 flex-1 md:min-h-[500px]">
                    <div node_ref=map_ref id="map" class="absolute inset-0 rounded-lg shadow-lg border border-gray-200"></div>
                    // Below Leaflet's zoom control (top left, 10 px margin, two 30 px buttons).
                    <div class="absolute left-[11px] top-[85px] z-[1000] flex flex-col overflow-hidden rounded border-2 border-black/20 bg-clip-padding">
                        <button
                            type="button"
                            class="flex h-[30px] w-[30px] items-center justify-center bg-white text-gray-800 hover:bg-gray-100"
                            title=move || i.t("Volver a la vista inicial", "Back to the initial view")
                            aria-label=move || i.t("Volver a la vista inicial", "Back to the initial view")
                            on:click=move |_| on_map(go_home)
                        >
                            <svg class="h-4 w-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round">
                                <path d="M3 11 12 3l9 8M5 9.5V21h5v-6h4v6h5V9.5" />
                            </svg>
                        </button>
                        <button
                            type="button"
                            class=move || {
                                let state = match locate.get() {
                                    Locate::Searching => "animate-pulse text-blue-600",
                                    Locate::On => "text-blue-600",
                                    _ => "text-gray-800",
                                };
                                format!("flex h-[30px] w-[30px] items-center justify-center border-t border-gray-300 bg-white hover:bg-gray-100 {state}")
                            }
                            title=move || i.t("Mi ubicación", "My location")
                            aria-label=move || i.t("Mi ubicación", "My location")
                            aria-pressed=move || matches!(locate.get(), Locate::Searching | Locate::On).to_string()
                            on:click=move |_| on_map(toggle_locate)
                        >
                            <svg class="h-4 w-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
                                <circle cx="12" cy="12" r="7" />
                                <circle cx="12" cy="12" r="2.5" fill="currentColor" />
                                <path d="M12 2v3M12 19v3M2 12h3M19 12h3" />
                            </svg>
                        </button>
                    </div>
                    // Field editors: add a tree at the crosshair.
                    <Show when=move || auth.can_edit_in_field()>
                        <div class="absolute left-[11px] top-[152px] z-[1000] overflow-hidden rounded border-2 border-black/20 bg-clip-padding">
                            <button
                                type="button"
                                class=move || format!(
                                    "flex h-[30px] w-[30px] items-center justify-center bg-white hover:bg-gray-100 {}",
                                    if edit.edit.with(Edit::is_new_tree) { "text-red-700" } else { "text-primary-700" }
                                )
                                title=move || i.t("Añadir árbol", "Add tree")
                                aria-label=move || i.t("Añadir árbol", "Add tree")
                                on:click=move |_| {
                                    selected_tree.set(None);
                                    edit.edit.set(Edit::Place(map_edit::Draft::new_tree()));
                                }
                            >
                                <svg class="h-4 w-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round">
                                    <path d="M12 5v14M5 12h14" />
                                </svg>
                            </button>
                        </div>
                        <PlacingBar />
                        // Legend of the yellow points, while there are any.
                        <Show when=move || edit.open.with(|o| !o.is_empty()) && !edit.edit.with(Edit::is_placing)>
                            <div class="pointer-events-none absolute bottom-2 left-2 z-[1000] flex items-center gap-1.5 rounded-full bg-white/90 px-2.5 py-1 text-xs font-medium text-gray-800 shadow">
                                <span class="inline-block h-3 w-3 rounded-full border-2 border-amber-800 bg-amber-400"></span>
                                {move || {
                                    let n = edit.open.with(Vec::len);
                                    let mine = edit.open.with(|o| o.iter().filter(|p| p["mine"].as_bool() == Some(true)).count());
                                    let what = if n == 1 { i.t("cambio en espera de aprobación", "change waiting for approval") } else { i.t("cambios en espera de aprobación", "changes waiting for approval") };
                                    if mine > 0 && mine < n {
                                        format!("{n} {what} ({mine} {})", if mine == 1 { i.t("suyo", "yours") } else { i.t("suyos", "yours") })
                                    } else {
                                        format!("{n} {what}")
                                    }
                                }}
                            </div>
                        </Show>
                    </Show>
                    <Crosshair />
                    {move || match locate.get() {
                        Locate::Error(code) => Some(view! {
                            <div role="alert" class="absolute left-[52px] top-[85px] z-[1000] max-w-xs rounded border border-gray-200 bg-white px-3 py-2 text-sm text-gray-700 shadow">
                                {locate_error_text(code, i.lang())}
                            </div>
                        }),
                        _ => None,
                    }}
                    <MapToolbar tools />
                </div>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Leaflet logic
// ---------------------------------------------------------------------------

/// Wrap a Rust closure as a JS function. Leaked on purpose: Leaflet keeps the handlers
/// for the map's lifetime (KNOWN ISSUE: they are never unregistered).
fn js_fn1(f: impl FnMut(JsValue) + 'static) -> JsValue {
    Closure::<dyn FnMut(JsValue)>::new(f).into_js_value()
}

fn set(obj: &Object, key: &str, val: &JsValue) {
    let _ = Reflect::set(obj, &key.into(), val);
}

fn event_target(e: &JsValue) -> Layer {
    Reflect::get(e, &"target".into())
        .unwrap_or(JsValue::UNDEFINED)
        .unchecked_into()
}

fn init_map(
    container: &web_sys::HtmlElement,
    selected_region: RwSignal<Region>,
    selected_tree: RwSignal<Option<TreeRecord>>,
    highlight: Highlight,
    tools: ToolSignals,
    locate: RwSignal<Locate>,
    edit: EditCtx,
) -> Option<Rc<MapState>> {
    // `trackResize: false`: `watch_resize` follows every size change of the container.
    let map = match L::map_with(container, &to_js(&json!({ "trackResize": false }))) {
        Ok(map) => map,
        Err(e) => {
            web_sys::console::error_2(&"Error initializing map:".into(), &e);
            return None;
        }
    };
    let (center, zoom) = saved_view().unwrap_or((HOME_CENTER, HOME_ZOOM));
    map.set_view(&to_js(&json!(center)), zoom);

    // OSM publishes tiles up to zoom 19. `maxNativeZoom` makes Leaflet upscale the z19 tiles
    // for zooms 20-23 (where the tree points are) instead of requesting tiles that do not
    // exist. A tile that really fails to load is left empty.
    L::tile_layer(
        "https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png",
        &to_js(&json!({
            "maxZoom": 23,
            "maxNativeZoom": 19,
            "attribution": "© OpenStreetMap contributors",
            "keepBuffer": 10
        })),
    )
    .add_to(&map);

    // Above the comunas / barrios (overlayPane, 400) and below the markers (600). Not
    // clickable: clicks reach the layers underneath (and the map, while drawing).
    // The user's location goes above the tree points (markers, 600) and is not clickable
    // either, so the trees under it can still be opened.
    // The heading wedge sits just below the location dot and circle.
    // Changes waiting for approval go just above the tree points, yellow, so the team
    // sees which trees were already done; clicks pass through to the point underneath.
    for (pane, z) in [("zone", "440"), ("results", "450"), (map_compass::PANE, map_compass::PANE_Z), ("pending", "620"), ("location", "650")] {
        let style = map.create_pane(pane).style();
        let _ = style.set_property("z-index", z);
        let _ = style.set_property("pointer-events", "none");
    }
    let zone_layer = L::feature_group();
    let draft_layer = L::layer_group();
    let result_layer = L::layer_group();
    let location_layer = L::layer_group();
    let edit_layer = L::layer_group();
    let pending_layer = L::layer_group();
    for layer in [&zone_layer, &draft_layer, &result_layer, &location_layer, &edit_layer, &pending_layer] {
        layer.add_to(&map);
    }

    let compass = Compass::new(map.get_container());
    let st = Rc::new(MapState {
        map,
        shown_labels: RefCell::new(HashSet::new()),
        point_layer: L::layer_group(),
        locality_layer: L::feature_group(),
        neighborhood_layer: L::feature_group(),
        locality_labels: L::layer_group(),
        neighborhood_labels: L::layer_group(),
        loaded_neighborhoods: RefCell::new(HashSet::new()),
        point_seq: Cell::new(0),
        selected_region,
        selected_tree,
        highlight,
        tools,
        zone_layer,
        draft_layer,
        result_layer,
        result_renderer: L::canvas(&to_js(&json!({ "pane": "results" }))),
        result_points: RefCell::new(Vec::new()),
        result_radius: Cell::new(0.0),
        home_stats: RefCell::new(None),
        location_layer,
        locate,
        centered_on_user: Cell::new(Centered::No),
        compass,
        reveal: Rc::new(RefCell::new(None)),
        point_markers: RefCell::new(Vec::new()),
        hover: RefCell::new(None),
        crosshair_on: Cell::new(true),
        hover_pending: Cell::new(false),
        mouse_hover: Cell::new(false),
        edit_layer,
        pending_layer,
        edit,
    });
    edit.center.set(center_of(&st.map));

    watch_resize(&st);
    load_localities(st.clone());

    // Drawing the area of interest: each click adds a vertex, a double click closes it.
    // Otherwise a click may land on a query-result dot.
    let st_click = st.clone();
    st.map.on(
        "click",
        &js_fn1(move |e| {
            let latlng = Reflect::get(&e, &"latlng".into()).unwrap_or(JsValue::UNDEFINED);
            let coord = |k: &str| Reflect::get(&latlng, &k.into()).ok().and_then(|v| v.as_f64());
            let (Some(lat), Some(lng)) = (coord("lat"), coord("lng")) else { return };
            if tools.is_drawing() {
                tools.add_vertex(lat, lng);
            } else {
                pick_result(&st_click, lat, lng);
            }
        }),
    );
    st.map.on(
        "dblclick",
        &js_fn1(move |_| {
            if tools.is_drawing() {
                tools.finish_drawing();
            }
        }),
    );

    {
        let st = st.clone();
        st.clone().map.on(
            "zoomend",
            &js_fn1(move |_| {
                toggle_layers_by_zoom(&st);
                st.compass.resize(st.map.get_zoom());
            }),
        );
    }
    {
        let st = st.clone();
        st.clone()
            .map
            .on("locationfound", &js_fn1(move |e| show_location(&st, &e)));
    }
    {
        let st = st.clone();
        st.clone().map.on(
            "locationerror",
            &js_fn1(move |e| {
                let code = Reflect::get(&e, &"code".into())
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(2.0) as u8;
                // While following the user, a lost or late update (common when the
                // device is still) keeps the last position; only a revoked permission
                // stops it.
                if matches!(st.locate.get_untracked(), Locate::On) && code != 1 {
                    return;
                }
                stop_locating(&st);
                st.locate.try_set(Locate::Error(code));
            }),
        );
    }
    {
        // The crosshair follows the map's center while it moves.
        let st = st.clone();
        st.clone().map.on(
            "move",
            &js_fn1(move |_| {
                st.edit.center.try_set(center_of(&st.map));
                schedule_hover(&st);
            }),
        );
    }
    {
        let st = st.clone();
        // Loads once the map settles: opening the sidebar resizes the map step by step during
        // its transition, and each step ends a move; one request per step flooded the API
        // (dozens of point requests that held up the next page's).
        let settle = Rc::new(Cell::new(0u64));
        st.clone().map.on(
            "moveend",
            &js_fn1(move |_| {
                save_view(&st.map);
                let n = settle.get() + 1;
                settle.set(n);
                let (st, settle) = (st.clone(), settle.clone());
                set_timeout(
                    move || {
                        if settle.get() == n {
                            load_neighborhoods_in_view(st.clone());
                            load_points_by_zoom(st);
                        }
                    },
                    SETTLE,
                );
            }),
        );
    }
    // The saved view was set before these handlers existed, so no `moveend` loaded what it
    // shows: when the map reopens on a close-up, load the barrios and the tree points now.
    toggle_layers_by_zoom(&st);
    load_neighborhoods_in_view(st.clone());
    load_points_by_zoom(st.clone());
    Some(st)
}

/// Opens the sheet of the tree the inventory sent, once its record arrives, and
/// highlights its point if it is already drawn.
fn open_focus(st: Rc<MapState>, id: i64, lat: f64, lon: f64) {
    spawn_local(async move {
        let url = format!("{API_BASE}/api/v1/biodiversity/records/{id}/");
        match get_json(&url).await {
            Ok(record) => {
                let Some(tree) = tree_from_record(&record) else { return };
                *st.reveal.borrow_mut() = Some(L::lat_lng(lat, lon));
                let marker = st.point_markers.borrow().iter().find(|p| p.0 == id).map(|p| p.3.clone());
                if let Some(m) = marker {
                    highlight(st.highlight, id, &m);
                }
                st.selected_tree.try_set(Some(tree));
            }
            Err(e) => console_error("Error loading tree:", &e),
        }
    });
}

/// Below Tailwind's `md` breakpoint (768 px): a phone.
fn is_narrow() -> bool {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|w| w.as_f64())
        .is_some_and(|w| w < 768.0)
}

/// Keeps the map in place when its container changes size (the panel or the app's sidebar
/// folded / unfolded, the window resized): what stays on screen does not move, the map
/// only shows more or less around it. Leaflet's `invalidateSize` alone would keep the
/// center, shifting everything by half the change.
fn watch_resize(st: &Rc<MapState>) {
    let container = st.map.get_container();
    let last = Cell::new(None::<(f64, f64)>);
    let st = st.clone();
    let el = container.clone();
    let on_resize = Closure::<dyn FnMut(JsValue)>::new(move |_: JsValue| {
        let rect = el.get_bounding_client_rect();
        let (left, top) = (rect.left(), rect.top());
        st.map.invalidate_size_with(&to_js(&json!({ "pan": false })));
        if let Some((l, t)) = last.replace(Some((left, top))) {
            let (dx, dy) = (left - l, top - t);
            if dx != 0.0 || dy != 0.0 {
                st.map.pan_by(&to_js(&json!([dx, dy])), &to_js(&json!({ "animate": false })));
            }
        }
        if st.selected_tree.with_untracked(Option::is_some)
            && let Some(point) = st.reveal.borrow_mut().take()
        {
            st.map.pan_inside(&point, &to_js(&json!({ "padding": [40, 40], "animate": false })));
        }
    });
    if let Ok(observer) = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()) {
        observer.observe(&container);
    }
    // Leaked like the other map handlers (KNOWN ISSUE: never unregistered).
    on_resize.forget();
}

// ---------------------------------------------------------------------------
// Home and "my location" buttons
// ---------------------------------------------------------------------------

/// Back to the initial view and the city summary.
fn go_home(st: &MapState) {
    st.map.set_view(&to_js(&json!(HOME_CENTER)), HOME_ZOOM);
    st.selected_tree.set(None);
    if let Some(stats) = st.home_stats.borrow().clone() {
        st.selected_region.set(Region {
            name: OVERVIEW.into(),
            statistics: stats,
        });
    }
}

/// Start following the user's position (browser geolocation: GPS on a phone, Wi-Fi or IP
/// on a computer), or stop it.
fn toggle_locate(st: &MapState) {
    if matches!(st.locate.get_untracked(), Locate::Searching | Locate::On) {
        stop_locating(st);
        st.locate.set(Locate::Off);
    } else {
        st.centered_on_user.set(Centered::No);
        st.locate.set(Locate::Searching);
        // Inside the click: iOS asks for motion access only from a user gesture.
        st.compass.start();
        st.map.locate(&to_js(&json!({
            "watch": true,
            "setView": false,
            "enableHighAccuracy": true,
            "timeout": 20000,
            "maximumAge": 10000
        })));
    }
}

fn stop_locating(st: &MapState) {
    st.map.stop_locate();
    st.compass.stop();
    st.location_layer.clear_layers();
}

/// A blue dot at the position, a circle of its accuracy and, on a phone, a wedge towards
/// where it faces (`map_compass`); the first fix zooms in to the tree points around it.
fn show_location(st: &MapState, e: &JsValue) {
    if st.locate.get_untracked() == Locate::Off {
        return; // stopped while the browser was still answering
    }
    let latlng = Reflect::get(e, &"latlng".into()).unwrap_or(JsValue::UNDEFINED);
    let accuracy = Reflect::get(e, &"accuracy".into())
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    st.location_layer.clear_layers();
    let area = L::circle(
        &latlng,
        &to_js(&json!({
            "pane": "location", "interactive": false, "radius": accuracy,
            "color": "#2563EB", "weight": 1, "fillColor": "#3B82F6", "fillOpacity": 0.12
        })),
    );
    st.location_layer.add_child(&area);
    let num = |obj: &JsValue, k: &str| Reflect::get(obj, &k.into()).ok().and_then(|v| v.as_f64());
    let lat = num(&latlng, "lat").unwrap_or(0.0);
    let gps_course = num(e, "heading").zip(num(e, "speed"));
    st.compass
        .add_wedge(&st.location_layer, &latlng, (lat, accuracy), st.map.get_zoom(), gps_course);
    st.location_layer.add_child(&L::circle_marker(
        &latlng,
        &to_js(&json!({
            "pane": "location", "interactive": false, "radius": 8,
            "color": "#FFFFFF", "weight": 3, "fillColor": "#2563EB", "fillOpacity": 1
        })),
    ));
    let centered = st.centered_on_user.get();
    if accuracy <= PRECISE_M {
        if centered != Centered::Precise {
            st.map.set_view(&latlng, st.map.get_zoom().max(LOCATE_ZOOM));
            st.centered_on_user.set(Centered::Precise);
        }
    } else if centered == Centered::No {
        // Frame the area of the approximate fix instead of zooming in on a wrong spot.
        st.map.fit_bounds(&area.get_bounds(), &to_js(&json!({ "maxZoom": 17 })));
        st.centered_on_user.set(Centered::Approximate);
    }
    st.locate.set(Locate::On);
}

// ---------------------------------------------------------------------------
// Toolbar: area of interest, polygon being drawn, query result
// ---------------------------------------------------------------------------

const ZONE_STYLE: &str = r##"{"pane": "zone", "interactive": false, "color": "#1D4ED8", "weight": 3, "fillColor": "#3B82F6", "fillOpacity": 0.08}"##;
const DRAFT_LINE: &str = r##"{"pane": "zone", "interactive": false, "color": "#1D4ED8", "weight": 2, "dashArray": "6 6", "fillColor": "#3B82F6", "fillOpacity": 0.1}"##;
const DRAFT_VERTEX: &str = r##"{"pane": "zone", "interactive": false, "radius": 5, "color": "#1D4ED8", "weight": 2, "fillColor": "#FFFFFF", "fillOpacity": 1}"##;

fn draw_zone(st: &MapState, zone: Option<&Zone>) {
    st.zone_layer.clear_layers();
    let Some(zone) = zone else { return };
    let opts = Object::new();
    set(&opts, "style", &style(ZONE_STYLE));
    let layer = L::geo_json(&to_js(&zone.geometry), &opts);
    layer.add_to(&st.zone_layer);
    let bounds = layer.get_bounds();
    if bounds.is_valid() {
        fit_above_toolbar(st, &bounds, 19.0);
    }
}

/// Frame `bounds` in the part of the map not covered by the toolbar and its open panel
/// (bottom center), keeping at least 200 px of map.
fn fit_above_toolbar(st: &MapState, bounds: &L::LatLngBounds, max_zoom: f64) {
    let map_height = f64::from(st.map.get_container().client_height());
    let panel = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(PANEL_ID))
        .map_or(0.0, |p| f64::from(p.client_height()) + 12.0);
    // Toolbar: 24 px from the bottom + ~50 px high, plus a margin.
    let bottom = (panel + 100.0).min((map_height - 200.0).max(60.0));
    st.map.fit_bounds(
        bounds,
        &to_js(&json!({ "paddingTopLeft": [40, 40], "paddingBottomRight": [40, bottom], "maxZoom": max_zoom })),
    );
}

/// Dashed outline (closed once there are three vertices) and a dot per vertex.
fn draw_draft(st: &MapState, draft: Option<&[[f64; 2]]>) {
    st.draft_layer.clear_layers();
    // While drawing, a double click closes the polygon instead of zooming, and the cursor
    // marks the drawing mode.
    let drawing = draft.is_some();
    toggle_map_handler(&st.map, "doubleClickZoom", !drawing);
    let css = st.map.get_container().style();
    let _ = if drawing { css.set_property("cursor", "crosshair") } else { css.remove_property("cursor").map(|_| ()) };

    let Some(vertices) = draft else { return };
    let latlngs = to_js(&json!(vertices));
    if vertices.len() >= 3 {
        L::polygon(&latlngs, &style(DRAFT_LINE)).add_to(&st.draft_layer);
    } else if vertices.len() == 2 {
        L::polyline(&latlngs, &style(DRAFT_LINE)).add_to(&st.draft_layer);
    }
    for [lat, lng] in vertices {
        L::circle_marker(&L::lat_lng(*lat, *lng), &style(DRAFT_VERTEX)).add_to(&st.draft_layer);
    }
}

/// `map.<handler>.enable()` / `.disable()` (e.g. `doubleClickZoom`).
fn toggle_map_handler(map: &LMap, handler: &str, enable: bool) {
    let Ok(h) = Reflect::get(map, &handler.into()) else { return };
    let method = if enable { "enable" } else { "disable" };
    if let Ok(f) = Reflect::get(&h, &method.into()).and_then(|f| f.dyn_into::<js_sys::Function>()) {
        let _ = f.call0(&h);
    }
}

/// The matching trees as amber dots; a single tree (a search by code) larger. Without an
/// area of interest the map moves to the result (the area already framed it otherwise).
fn draw_result(st: &MapState, result: Option<&QueryResult>) {
    st.result_layer.clear_layers();
    let Some(result) = result else {
        st.result_points.borrow_mut().clear();
        return;
    };
    let single = result.count == 1;
    *st.result_points.borrow_mut() = result.points.clone();
    st.result_radius.set(if single { 10.0 } else { 4.0 });
    let opts = style(&json!({
        "pane": "results",
        "interactive": false,
        "radius": if single { 10 } else { 4 },
        "color": "#78350F",
        "weight": if single { 2 } else { 1 },
        "fillColor": "#FBBF24",
        "fillOpacity": 0.9
    }).to_string());
    set(opts.unchecked_ref(), "renderer", &st.result_renderer);
    for (_, lat, lon) in &result.points {
        L::circle_marker(&L::lat_lng(*lat, *lon), &opts).add_to(&st.result_layer);
    }
    let framed_by_zone = st.tools.zone.with_untracked(Option::is_some);
    if let (Some([w, s, e, n]), false) = (result.bbox, framed_by_zone) {
        let bounds = L::lat_lng_bounds(&to_js(&json!([[s, w], [n, e]])));
        fit_above_toolbar(st, &bounds, 20.0);
    }
}

/// Extra reach (px) around a result dot, so a finger can hit a 4 px dot.
const PICK_SLACK_PX: f64 = 10.0;

/// A click on a query-result dot opens that tree's sheet. From zoom 19 the regular tree
/// points (clickable, under the result canvas) answer instead.
fn pick_result(st: &Rc<MapState>, lat: f64, lng: f64) {
    let zoom = st.map.get_zoom();
    if zoom >= 19.0 {
        return;
    }
    let reach = st.result_radius.get() + PICK_SLACK_PX;
    let picked = nearest_point(&st.result_points.borrow(), lat, lng, zoom, reach);
    let Some((id, plat, plng)) = picked else { return };
    let st = st.clone();
    spawn_local(async move {
        let url = format!("{API_BASE}/api/v1/biodiversity/records/{id}/");
        match get_json(&url).await {
            Ok(record) => {
                if let Some(tree) = tree_from_record(&record) {
                    *st.reveal.borrow_mut() = Some(L::lat_lng(plat, plng));
                    st.selected_tree.try_set(Some(tree));
                }
            }
            Err(e) => console_error("Error loading tree:", &e),
        }
    });
}

fn center_of(map: &LMap) -> (f64, f64) {
    let c = map.get_center();
    let num = |k: &str| Reflect::get(&c, &k.into()).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    (num("lat"), num("lng"))
}

/// Update the crosshair highlight once per animation frame while the map moves.
fn schedule_hover(st: &Rc<MapState>) {
    if !st.crosshair_on.get() || st.hover_pending.replace(true) {
        return;
    }
    let st = st.clone();
    request_animation_frame(move || {
        st.hover_pending.set(false);
        update_hover(&st);
    });
}

/// Highlight the tree point under the crosshair (only drawn, never selected: a click or
/// a tap still selects). The selected point keeps its own style.
fn update_hover(st: &MapState) {
    if st.mouse_hover.get() {
        return;
    }
    if !st.crosshair_on.get() || st.map.get_zoom() < 19.0 {
        return clear_hover(st);
    }
    let (lat, lng) = center_of(&st.map);
    let found = {
        let markers = st.point_markers.borrow();
        let points: Vec<(i64, f64, f64)> = markers.iter().map(|(id, la, lo, _)| (*id, *la, *lo)).collect();
        nearest_point(&points, lat, lng, st.map.get_zoom(), HOVER_REACH_PX)
            .and_then(|(id, ..)| markers.iter().find(|m| m.0 == id).map(|m| (id, m.3.clone())))
    };
    set_hover(st, found);
}

/// Draw `found` as the one hovered point (or none), undoing the previous one.
fn set_hover(st: &MapState, found: Option<(i64, Layer)>) {
    let current = st.hover.borrow().as_ref().map(|(id, _)| *id);
    if current == found.as_ref().map(|(id, _)| *id) {
        return;
    }
    clear_hover(st);
    if let Some((id, marker)) = found {
        if !is_highlighted(st.highlight, id) {
            marker.set_style(&style(HOVER_STYLE));
            marker.set_radius(HOVER_RADIUS);
            marker.bring_to_front();
        }
        *st.hover.borrow_mut() = Some((id, marker));
    }
}

fn clear_hover(st: &MapState) {
    if let Some((id, marker)) = st.hover.borrow_mut().take() {
        if !is_highlighted(st.highlight, id) {
            marker.set_style(&style(POINT_STYLE));
            marker.set_radius(5.0);
        }
    }
}

/// True on devices with a real hover (mouse, trackpad). Touch screens fire `mouseover`
/// on a tap but never `mouseout`, which would leave a point highlighted.
fn can_hover() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(hover: hover)").ok().flatten())
        .is_some_and(|m| m.matches())
}

fn is_highlighted(h: Highlight, id: i64) -> bool {
    h.with_value(|v| v.as_ref().map(|(i, _)| *i) == Some(id))
}

/// Position in Web Mercator pixels at `zoom` (256 px tiles), as Leaflet draws it.
fn world_px(lat: f64, lng: f64, zoom: f64) -> (f64, f64) {
    let size = 256.0 * 2f64.powf(zoom);
    let s = lat.to_radians().sin();
    let x = (lng + 180.0) / 360.0 * size;
    let y = (0.5 - ((1.0 + s) / (1.0 - s)).ln() / (4.0 * std::f64::consts::PI)) * size;
    (x, y)
}

/// The point closest on screen to `(lat, lng)` within `max_px`.
fn nearest_point(points: &[(i64, f64, f64)], lat: f64, lng: f64, zoom: f64, max_px: f64) -> Option<(i64, f64, f64)> {
    let (cx, cy) = world_px(lat, lng, zoom);
    points
        .iter()
        .map(|&(id, plat, plng)| {
            let (x, y) = world_px(plat, plng, zoom);
            ((x - cx).hypot(y - cy), (id, plat, plng))
        })
        .filter(|(d, _)| *d <= max_px)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, p)| p)
}

fn load_localities(st: Rc<MapState>) {
    spawn_local(async move {
        let requests = (1..=13)
            .map(|id| format!("{API_BASE}/api/v1/places/localities/{id}/"))
            .collect::<Vec<_>>();
        // KNOWN ISSUE: all-or-nothing, one failed request discards every comuna.
        let (result, (stats, overall)) = futures::join!(
            try_join_all(requests.iter().map(|u| get_json(u))),
            load_statistics("localities"),
        );

        // City-wide totals for the default panel (only while it is still showing).
        if let Some(overall) = overall {
            *st.home_stats.borrow_mut() = Some(panel_stats(&overall, json!(0)));
            st.selected_region.try_update(|r| {
                if r.name == OVERVIEW {
                    // healthIndex 0 keeps the panel's tree-per-capita placeholder.
                    r.statistics = panel_stats(&overall, json!(0));
                }
            });
        }

        let responses = match result {
            Ok(r) => r,
            Err(e) => return console_error("Error loading communes:", &e),
        };

        st.shown_labels.borrow_mut().clear();
        st.locality_labels.clear_layers();

        for data in responses {
            if !truthy(&data["boundary"]["coordinates"]) {
                continue;
            }

            let name = if truthy(&data["name"]) {
                js_string(Some(&data["name"]))
            } else {
                format!("Comuna {}", js_string(data.get("id")))
            };
            let statistics = data["id"]
                .as_i64()
                .and_then(|id| stats.get(&id).cloned())
                .unwrap_or_else(|| json!({}));

            let feature = json!({
                "type": "Feature",
                "geometry": data["boundary"],
                "properties": { "name": name, "statistics": statistics }
            });

            let on_each_feature = {
                let st = st.clone();
                let data = data.clone();
                let props = feature["properties"].clone();
                Closure::<dyn FnMut(JsValue, JsValue)>::new(move |_feature: JsValue, layer: JsValue| {
                    on_each_locality(&st, &data, &props, layer.unchecked_into());
                })
                .into_js_value()
            };

            let opts = Object::new();
            set(&opts, "style", &to_js(&json!({
                "color": "#ffffff",
                "weight": 1,
                "fillColor": "#2F7B3D",
                "fillOpacity": 0.5
            })));
            set(&opts, "onEachFeature", &on_each_feature);

            let geo_layer = L::geo_json(&to_js(&feature), &opts);
            geo_layer.add_to(&st.locality_layer);
        }

        // Only shown at comuna zooms: the map may have opened on a saved close-up view.
        toggle_layers_by_zoom(&st);
    });
}

/// Body of the `onEachFeature` callback for comunas.
fn on_each_locality(st: &Rc<MapState>, data: &Value, props: &Value, layer: Layer) {
    let comuna = js_or(&props["name"], "Unknown Region");

    if !st.shown_labels.borrow().contains(&comuna) {
        let center = match data["id"].as_i64().and_then(comuna_coords) {
            Some((lat, lng)) => L::lat_lng(lat, lng),
            None => {
                let bounds = layer.get_bounds();
                if !bounds.is_valid() {
                    // KNOWN ISSUE: this `return` exits the whole callback, so the hover/click
                    // handlers below are never registered for this comuna.
                    return;
                }
                bounds.get_center()
            }
        };

        let stats_html = if truthy(&props["statistics"]) {
            format!(
                r#"<div class="statistics">{}</div>"#,
                js_or(&props["statistics"]["totalTrees"], "N/A")
            )
        } else {
            String::new()
        };
        let icon = L::div_icon(&to_js(&json!({
            "className": "region-label",
            "html": format!(r#"<div class="label-content"><div class="region-name">{comuna}</div>{stats_html}</div>"#),
            "iconSize": [200, 50],
            "iconAnchor": [100, 25]
        })));

        let marker_opts = Object::new();
        set(&marker_opts, "icon", &icon);
        set(&marker_opts, "interactive", &JsValue::FALSE);
        let marker = L::marker(&center, &marker_opts);

        st.locality_labels.add_child(&marker);
        st.shown_labels.borrow_mut().insert(comuna.clone());
    }

    layer.on("mouseover", &js_fn1(|e| {
        event_target(&e).set_style(&to_js(&json!({ "fillOpacity": 0.7 })));
    }));
    layer.on("mouseout", &js_fn1(|e| {
        event_target(&e).set_style(&to_js(&json!({ "fillOpacity": 0.5 })));
    }));

    let st = st.clone();
    let props = props.clone();
    layer.on("click", &js_fn1(move |e| {
        // While drawing, clicks only add vertices (the map's own handler).
        if st.tools.is_drawing() {
            return;
        }
        let l = event_target(&e);
        let bounds = l.get_bounds();
        st.map.fit_bounds(&bounds, &to_js(&json!({ "padding": [10, 10], "maxZoom": 16 })));

        let statistics = if truthy(&props["statistics"]) { props["statistics"].clone() } else { missing_stats() };
        st.selected_region.try_set(Region { name: comuna.clone(), statistics });
        st.selected_tree.try_set(None);
    }));
}

/// Fetch the barrios intersecting the visible area (plus a margin, so small pans need no
/// request) that are not drawn yet, with their statistics, in one request.
fn load_neighborhoods_in_view(st: Rc<MapState>) {
    let zoom = st.map.get_zoom();
    if !(17.0..19.0).contains(&zoom) {
        return;
    }
    let b = st.map.get_bounds().pad(0.25);
    let exclude = {
        let mut ids: Vec<i64> = st.loaded_neighborhoods.borrow().iter().copied().collect();
        ids.sort_unstable();
        ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
    };
    let url = format!(
        "{API_BASE}/api/v1/places/neighborhoods/bbox/?min_lon={}&min_lat={}&max_lon={}&max_lat={}&exclude={exclude}",
        b.get_west(),
        b.get_south(),
        b.get_east(),
        b.get_north()
    );

    spawn_local(async move {
        let data = match get_json(&url).await {
            Ok(d) => d,
            Err(e) => return console_error("Error loading neighborhoods:", &e),
        };
        for n in data["results"].as_array().into_iter().flatten() {
            let Some(id) = n["id"].as_i64() else { continue };
            // Two overlapping requests may both return a barrio: draw it once.
            if !truthy(&n["boundary"]["coordinates"]) || !st.loaded_neighborhoods.borrow_mut().insert(id) {
                continue;
            }
            let name = if truthy(&n["name"]) { js_string(Some(&n["name"])) } else { format!("Barrio {id}") };
            let statistics = panel_stats(n, json!("N/A"));
            let feature = json!({
                "type": "Feature",
                "geometry": n["boundary"],
                "properties": { "name": name }
            });
            let geo_layer = L::geo_json(
                &to_js(&feature),
                &to_js(&json!({
                    "style": { "color": "#3333ff", "weight": 1, "fillColor": "#32CD32", "fillOpacity": 0.3 }
                })),
            );
            geo_layer.add_to(&st.neighborhood_layer);
            add_neighborhood_label(&st, &geo_layer, &name, Some(&statistics));
            on_neighborhood_events(&st, &geo_layer, name, Some(statistics));
        }
    });
}

/// "Name / tree count" label at the barrio's center (shown with the barrios, zoom 17-18).
fn add_neighborhood_label(st: &MapState, layer: &Layer, name: &str, statistics: Option<&Value>) {
    let bounds = layer.get_bounds();
    if !bounds.is_valid() {
        return;
    }
    let count = statistics.map(|s| js_or(&s["totalTrees"], "N/A")).unwrap_or_else(|| "N/A".into());
    let icon = L::div_icon(&to_js(&json!({
        "className": "region-label neighborhood-label",
        "html": format!(
            r#"<div class="label-content"><div class="region-name">{}</div><div class="statistics">{}</div></div>"#,
            escape_html(name),
            count
        ),
        "iconSize": [160, 40],
        "iconAnchor": [80, 20]
    })));
    let marker_opts = Object::new();
    set(&marker_opts, "icon", &icon);
    set(&marker_opts, "interactive", &JsValue::FALSE);
    st.neighborhood_labels.add_child(&L::marker(&bounds.get_center(), &marker_opts));
}

/// Hover highlight; click shows the barrio's statistics in the side panel.
fn on_neighborhood_events(st: &Rc<MapState>, layer: &Layer, name: String, statistics: Option<Value>) {
    layer.on("mouseover", &js_fn1(|e| {
        event_target(&e).set_style(&to_js(&json!({ "fillOpacity": 0.5 })));
    }));
    layer.on("mouseout", &js_fn1(|e| {
        event_target(&e).set_style(&to_js(&json!({ "fillOpacity": 0.3 })));
    }));

    let (region, tree, tools) = (st.selected_region, st.selected_tree, st.tools);
    layer.on("click", &js_fn1(move |_| {
        if tools.is_drawing() {
            return;
        }
        let statistics = statistics.clone().unwrap_or_else(missing_stats);
        region.try_set(Region { name: name.clone(), statistics });
        tree.try_set(None);
    }));
}

fn toggle_layers_by_zoom(st: &MapState) {
    let zoom = st.map.get_zoom();
    if zoom >= 19.0 {
        st.map.remove_layer(&st.locality_layer);
        st.map.remove_layer(&st.locality_labels);
        st.map.remove_layer(&st.neighborhood_layer);
        st.map.remove_layer(&st.neighborhood_labels);
    } else if zoom >= 17.0 {
        st.map.add_layer(&st.neighborhood_layer);
        st.map.add_layer(&st.neighborhood_labels);
        st.map.remove_layer(&st.locality_layer);
        st.map.remove_layer(&st.locality_labels);
    } else {
        st.map.add_layer(&st.locality_layer);
        st.map.add_layer(&st.locality_labels);
        st.map.remove_layer(&st.neighborhood_layer);
        st.map.remove_layer(&st.neighborhood_labels);
    }
}

/// A biodiversity record (`/records/bbox/` item or `/records/<id>/`) as the panel's tree.
fn tree_from_record(record: &Value) -> Option<TreeRecord> {
    let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    Some(TreeRecord {
        id: record["id"].as_i64()?,
        common_name: text(&record["common_name"]),
        scientific_name: text(&record["species"]["scientific_name"]).unwrap_or_else(|| "N/A".into()),
        species_id: record["species"]["id"].as_i64(),
        life_form: text(&record["species"]["life_form"]).unwrap_or_default(),
        neighborhood: text(&record["neighborhood"]["name"]),
        site: text(&record["site"]["name"]),
        lat: record["latitude"].as_f64(),
        lon: record["longitude"].as_f64(),
    })
}

fn load_points_by_zoom(st: Rc<MapState>) {
    let zoom = st.map.get_zoom();
    if zoom < 19.0 {
        st.map.remove_layer(&st.point_layer);
        st.point_markers.borrow_mut().clear();
        clear_hover(&st);
        return;
    }

    let seq = st.point_seq.get() + 1;
    st.point_seq.set(seq);
    let b = st.map.get_bounds();
    let url = format!(
        "{API_BASE}/api/v1/biodiversity/records/bbox/?min_lon={}&min_lat={}&max_lon={}&max_lat={}",
        b.get_west(),
        b.get_south(),
        b.get_east(),
        b.get_north()
    );

    spawn_local(async move {
        let data = match get_json(&url).await {
            Ok(d) => d,
            Err(e) => return console_error("Error loading points:", &e),
        };
        // The map moved again while this request was in flight.
        if st.point_seq.get() != seq || st.map.get_zoom() < 19.0 {
            return;
        }

        st.point_layer.clear_layers();
        st.point_markers.borrow_mut().clear();
        st.hover.borrow_mut().take(); // its marker is gone
        st.mouse_hover.set(false);
        let mouse = can_hover();

        let Some(records) = data.as_array() else {
            return console_error("Error loading points:", "response is not an array");
        };

        for record in records {
            if !(truthy(&record["latitude"]) && truthy(&record["longitude"])) {
                continue;
            }
            let marker = L::circle_marker(
                &to_js(&json!([record["latitude"], record["longitude"]])),
                &style(POINT_STYLE),
            );

            let Some(tree) = tree_from_record(record) else { continue };
            let id = tree.id;

            // Points are rebuilt on every pan/zoom: keep the selected one highlighted.
            if st.selected_tree.with_untracked(|t| t.as_ref().map(|t| t.id)) == Some(id) {
                highlight(st.highlight, id, &marker);
            }

            let (selected_tree, h, m, tools) = (st.selected_tree, st.highlight, marker.clone(), st.tools);
            let reveal = st.reveal.clone();
            marker.on("click", &js_fn1(move |_| {
                if tools.is_drawing() {
                    return;
                }
                *reveal.borrow_mut() = Some(m.get_lat_lng());
                highlight(h, id, &m);
                selected_tree.try_set(Some(tree.clone()));
            }));

            // Desktop: the point under the mouse stands out; only a click selects it.
            if mouse {
                let (over, out, m) = (st.clone(), st.clone(), marker.clone());
                marker.on("mouseover", &js_fn1(move |_| {
                    over.mouse_hover.set(true);
                    set_hover(&over, Some((id, m.clone())));
                }));
                marker.on("mouseout", &js_fn1(move |_| {
                    out.mouse_hover.set(false);
                    clear_hover(&out);
                    update_hover(&out);
                }));
            }

            if let (Some(lat), Some(lon)) = (record["latitude"].as_f64(), record["longitude"].as_f64()) {
                st.point_markers.borrow_mut().push((id, lat, lon, marker.clone()));
            }
            marker.add_to(&st.point_layer);
        }

        st.point_layer.add_to(&st.map);
        update_hover(&st);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_separator() {
        assert_eq!(fmt_thousands(0), "0");
        assert_eq!(fmt_thousands(936), "936");
        assert_eq!(fmt_thousands(6646), "6,646");
        assert_eq!(fmt_thousands(101228), "101,228");
        assert_eq!(fmt_thousands(1234567), "1,234,567");
    }

    #[test]
    fn picks_the_nearest_result_dot_within_reach() {
        // At zoom 16 one pixel is ~2.4 m (0.000021 deg) in Ibagué.
        let pts = [(1, 4.4389, -75.2322), (2, 4.4389, -75.2321), (3, 4.45, -75.25)];
        let near_2 = nearest_point(&pts, 4.4389, -75.23212, 16.0, 14.0);
        assert_eq!(near_2.map(|p| p.0), Some(2));
        assert_eq!(nearest_point(&pts, 4.43, -75.22, 16.0, 14.0), None);
        assert_eq!(nearest_point(&[], 4.4389, -75.2322, 16.0, 14.0), None);
    }

    #[test]
    fn location_errors_are_explained() {
        assert!(locate_error_text(1, Lang::Es).contains("permiso"));
        assert!(locate_error_text(3, Lang::En).contains("too long"));
        assert_eq!(locate_error_text(9, Lang::Es), locate_error_text(2, Lang::Es));
    }

    #[test]
    fn panel_stats_shape() {
        let s = panel_stats(&json!({"total_trees": 7759, "species_count": 240, "avg_height_m": 8.1}), json!("N/A"));
        assert_eq!(s["totalTrees"], "7,759");
        assert_eq!(s["speciesCount"], "240");
        assert_eq!(s["avgHeight"], "8.10");
        let empty = panel_stats(&json!({"total_trees": 0, "species_count": 0, "avg_height_m": null}), json!("N/A"));
        assert_eq!(empty["avgHeight"], "N/A");
        assert_eq!(empty["carbonStock"], "N/A");
        let services = panel_stats(&json!({"total_trees": 1, "carbon_t": 21081.9, "rain_interception_m3": 303101.0}), json!("N/A"));
        assert_eq!(services["carbonStock"], "21,082");
        assert_eq!(services["rainInterception"], "303,101");
        assert_eq!(panel_stats(&json!({"carbon_t": 12.34}), json!("N/A"))["carbonStock"], "12.3");
    }
}
