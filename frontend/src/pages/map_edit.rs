//! Field editing on the main map, for users with the field permission
//! (`fieldwork.add_fieldproposal`; the server checks it on every request).
//!
//! The sheet of a chosen tree offers "Edit record": the side panel turns into the record
//! editor, a list of modules (photo, taxonomy, state, measurements, geography, comments)
//! filled with what the census says today (`fieldwork/current/<id>/`); only what changes
//! is sent. A map button adds a new tree at the crosshair with the same editor. Choosing
//! a location (new tree, or "Move on the map") pans the map under the crosshair; the
//! editor keeps what was typed meanwhile.
//!
//! Nothing changes in the census from here: each edit is sent as a proposal with its photo
//! (`POST fieldwork/proposals/`, kind `NW` or `ED`) and waits until a reviewer approves
//! it on a PC (Reports page). Meanwhile the tree shows yellow on the team's map
//! (`fieldwork/open/`), and its author may open the proposal again in the same editor
//! and save it (`PUT fieldwork/proposals/<id>/`) or withdraw it (Reports, "My
//! submissions"). Every proposal carries an id made on the phone
//! (`client_id`): sending it again after a lost connection returns the first one instead
//! of a duplicate.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;

use crate::api::API_BASE;
use crate::auth::Auth;
use crate::i18n::I18n;
use crate::interop::leaflet::{self as L, Layer};
use crate::interop::to_js;
use crate::pages::species::model::{PLANTING_SITES, fetch_all_species, fmt_num};

use super::tree_panel::TreeRecord;

const MAX_PHOTO_BYTES: f64 = 15.0 * 1024.0 * 1024.0;

const BTN: &str = "inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg px-3 py-2.5 text-sm font-semibold transition-colors disabled:opacity-50";
const BTN_PRIMARY: &str = "bg-primary-700 text-white hover:bg-primary-800 active:bg-primary-800";
const BTN_SECONDARY: &str = "border border-gray-300 bg-white text-gray-800 hover:bg-gray-50 active:bg-gray-100";
const INPUT: &str = "w-full rounded-lg border border-gray-300 px-3 py-2 text-base focus:outline-none focus:ring-2 focus:ring-primary-500";
const INPUT_CHANGED: &str = "w-full rounded-lg border border-amber-400 bg-amber-50 px-3 py-2 text-base focus:outline-none focus:ring-2 focus:ring-primary-500";
const LABEL: &str = "block text-xs font-semibold uppercase tracking-wider text-gray-500 mb-1";
const HINT: &str = "mt-1 text-xs text-gray-500";

/// Why a tree no longer exists (`BiodiversityRecord.RemovalReason`).
pub const REMOVAL_REASONS: [(&str, &str, &str); 5] = [
    ("FE", "Talado", "Felled"),
    ("FA", "Caído", "Fallen"),
    ("DS", "Muerto en pie", "Dead standing"),
    ("TR", "Trasplantado", "Transplanted"),
    ("OT", "Otra razón", "Other"),
];

/// Measurement boxes: (proposal field, Spanish, English, unit).
pub const MEASURES: [(&str, &str, &str, &str); 4] = [
    ("dbh_cm", "DAP", "DBH", "cm"),
    ("total_height_m", "Altura total", "Total height", "m"),
    ("trunk_height_m", "Altura del fuste", "Trunk height", "m"),
    ("crown_diameter_m", "Diámetro de copa", "Crown diameter", "m"),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    New,
    Edit,
}

impl Kind {
    fn code(self) -> &'static str {
        match self {
            Kind::New => "NW",
            Kind::Edit => "ED",
        }
    }
    fn from_code(code: &str) -> Option<Self> {
        match code {
            "NW" => Some(Kind::New),
            "ED" => Some(Kind::Edit),
            _ => None,
        }
    }
}

/// A tree being edited.
#[derive(Clone, PartialEq, Debug)]
pub struct Picked {
    pub id: i64,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

impl Picked {
    pub fn from_tree(t: &TreeRecord) -> Option<Self> {
        let name = match &t.common_name {
            Some(c) => format!("{c} ({})", t.scientific_name),
            None => t.scientific_name.clone(),
        };
        Some(Picked { id: t.id, name, lat: t.lat?, lon: t.lon? })
    }
}

/// What the editor's boxes hold (text as typed).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Values {
    pub species_id: Option<i64>,
    pub species_text: String,
    pub common_name: String,
    pub planting_site: String,
    /// Empty: the tree still stands.
    pub removal_reason: String,
    /// One per `MEASURES`, same order.
    pub measures: [String; 4],
    pub hood_id: Option<i64>,
    pub hood_text: String,
    pub note: String,
}

/// An edit being filled in. `client_id` stays the same across retries.
#[derive(Clone, PartialEq, Debug)]
pub struct Draft {
    pub kind: Kind,
    pub tree: Option<Picked>,
    /// The location chosen on the map (new tree, or a move); `None`: unchanged.
    pub at: Option<(f64, f64)>,
    pub client_id: String,
    pub values: Values,
    /// The boxes were filled from the census once (not again after choosing a location).
    pub filled: bool,
    /// What the census says today (`fieldwork/current/<id>/`), for an edit.
    pub current: Option<Value>,
    pub photo: Option<web_sys::File>,
    /// A sent proposal being changed by its author (`fieldwork/proposals/<id>/`); its
    /// `has_photo` turns false when the author removes the photo it had.
    pub proposal: Option<Value>,
}

impl Draft {
    pub fn new_tree() -> Self {
        Draft {
            kind: Kind::New,
            tree: None,
            at: None,
            client_id: new_client_id(),
            values: Values::default(),
            filled: true,
            current: None,
            photo: None,
            proposal: None,
        }
    }
    /// A pending proposal of the author (record edit or new tree), to change it. For an
    /// edit, `tree` is the tree as the census has it; the boxes are filled once its
    /// current values arrive (`overlay_proposal`).
    pub fn from_proposal(p: &Value, tree: Option<Picked>) -> Option<Self> {
        let kind = Kind::from_code(p["kind"].as_str()?)?;
        let at = p["lat"].as_f64().zip(p["lon"].as_f64());
        let mut values = Values::default();
        if kind == Kind::New {
            overlay_proposal(&mut values, p);
            values.hood_id = p["neighborhood"].as_i64();
        }
        Some(Draft {
            kind,
            tree: if kind == Kind::Edit { Some(tree?) } else { None },
            at,
            client_id: p["client_id"].as_str().unwrap_or_default().to_string(),
            values,
            filled: kind == Kind::New,
            current: None,
            photo: None,
            proposal: Some(p.clone()),
        })
    }
    fn proposal_id(&self) -> Option<i64> {
        self.proposal.as_ref().and_then(|p| p["id"].as_i64())
    }
    pub fn edit(tree: Picked) -> Self {
        Draft { kind: Kind::Edit, tree: Some(tree), filled: false, ..Draft::new_tree() }
    }
}

/// Where the editing is: off (normal map), choosing a location with the crosshair, filling
/// the editor in the panel, or sent.
#[derive(Clone, PartialEq, Debug)]
pub enum Edit {
    Off,
    Place(Draft),
    Form(Draft),
    Sent(Value),
}

impl Edit {
    /// The crosshair places a location (the map is panned under it).
    pub fn is_placing(&self) -> bool {
        matches!(self, Edit::Place(_))
    }
    /// The side panel shows the editor or its result instead of the tree / statistics.
    pub fn in_panel(&self) -> bool {
        matches!(self, Edit::Form(_) | Edit::Sent(_))
    }
    pub fn is_new_tree(&self) -> bool {
        matches!(self, Edit::Place(d) | Edit::Form(d) if d.kind == Kind::New)
    }
}

/// Shared by the map page, its toolbar buttons and the tree sheet.
#[derive(Clone, Copy)]
pub struct EditCtx {
    pub edit: RwSignal<Edit>,
    /// The team's pending proposals (`fieldwork/open/`): yellow on the map.
    pub open: RwSignal<Vec<Value>>,
    /// The map's center (where the crosshair is), as `(lat, lon)`.
    pub center: RwSignal<(f64, f64)>,
}

impl EditCtx {
    pub fn provide() -> Self {
        let ctx = EditCtx { edit: RwSignal::new(Edit::Off), open: RwSignal::new(Vec::new()), center: RwSignal::new((0.0, 0.0)) };
        provide_context(ctx);
        ctx
    }
    pub fn use_ctx() -> Self {
        expect_context::<EditCtx>()
    }
}

/// "Edit record" in a tree's sheet (only for field editors).
#[component]
pub fn EditActions(tree: TreeRecord) -> impl IntoView {
    let auth = Auth::use_ctx();
    let i = I18n::use_ctx();
    let ctx = use_context::<EditCtx>();
    let Some((picked, ctx)) = Picked::from_tree(&tree).zip(ctx) else {
        return ().into_any();
    };
    let (edit, open) = (ctx.edit, ctx.open);
    let id = tree.id;
    // This tree's pending proposals: (proposal id, sent by me).
    let waiting = move || {
        open.with(|o| {
            o.iter()
                .filter(|p| p["record"].as_i64() == Some(id))
                .filter_map(|p| Some((p["id"].as_i64()?, p["mine"].as_bool() == Some(true), p["kind"].as_str() == Some("ED"))))
                .collect::<Vec<_>>()
        })
    };
    view! {
        <Show when=move || auth.can_edit_in_field()>
            {
                let p = picked.clone();
                let p2 = picked.clone();
                view! {
                    {move || {
                        let w = waiting();
                        let mine = w.iter().find(|(_, mine, edit)| *mine && *edit).map(|(pid, ..)| *pid);
                        let others = w.iter().filter(|(_, mine, _)| !mine).count();
                        let any_mine = w.iter().any(|(_, mine, _)| *mine);
                        (!w.is_empty()).then(|| {
                            let p2 = p2.clone();
                            view! {
                                <div class="mt-3 rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm text-amber-900">
                                    <p class="flex items-center gap-2 font-semibold">
                                        <span class="inline-block h-3 w-3 rounded-full border-2 border-amber-800 bg-amber-400"></span>
                                        {move || i.t("Cambio en espera de aprobación", "Change waiting for approval")}
                                    </p>
                                    <p class="mt-1 text-xs">
                                        {move || match (any_mine, others) {
                                            (true, 0) => i.t(
                                                "Usted ya envió un cambio de este árbol. Puede modificarlo aquí o eliminarlo en Reportes.",
                                                "You already sent a change for this tree. Change it here or withdraw it in Reports.",
                                            ),
                                            (true, _) => i.t(
                                                "Usted y otra persona del equipo enviaron cambios de este árbol.",
                                                "You and someone else on the team sent changes for this tree.",
                                            ),
                                            _ => i.t(
                                                "Otra persona del equipo ya envió un cambio de este árbol. Puede seguir con el siguiente.",
                                                "Someone else on the team already sent a change for this tree. You can go on to the next one.",
                                            ),
                                        }}
                                    </p>
                                    {mine.map(|pid| view! {
                                        <button type="button" class=format!("mt-2 w-full {BTN} {BTN_SECONDARY}")
                                            on:click=move |_| open_proposal(auth, edit, pid, Some(p2.clone()))>
                                            {move || i.t("Modificar mi envío", "Change my submission")}
                                        </button>
                                    })}
                                </div>
                            }
                        })
                    }}
                    <button
                        type="button"
                        class="flex w-full items-center gap-2 border-b border-gray-200 py-3 text-left text-base font-medium text-gray-700 hover:text-primary-700"
                        on:click=move |_| edit.set(Edit::Form(Draft::edit(p.clone())))
                    >
                        <svg class="h-5 w-5 shrink-0" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                            <path d="M4 20h4L18.5 9.5a2.1 2.1 0 0 0-3-3L5 17v3z" />
                            <path d="M13.5 6.5l3 3" />
                        </svg>
                        <span class="flex-1">{move || i.t("Editar registro", "Edit record")}</span>
                        <span class="text-gray-400">"›"</span>
                    </button>
                }
            }
        </Show>
    }
    .into_any()
}

/// Over the map while choosing a location with the crosshair: what to do, and confirm /
/// cancel.
#[component]
pub fn PlacingBar() -> impl IntoView {
    let i = I18n::use_ctx();
    let EditCtx { edit, center, .. } = EditCtx::use_ctx();
    let confirm = move |_| {
        if let Edit::Place(d) = edit.get_untracked() {
            edit.set(Edit::Form(Draft { at: Some(center.get_untracked()), ..d }));
        }
    };
    // Back to the editor when it was open (it keeps what was typed); a new tree not yet
    // placed is dropped.
    let cancel = move |_| {
        edit.set(match edit.get_untracked() {
            Edit::Place(d) if d.kind == Kind::Edit || d.at.is_some() => Edit::Form(d),
            _ => Edit::Off,
        })
    };
    view! {
        <Show when=move || edit.with(Edit::is_placing)>
            // Above the map's toolbar, so the zoom / home / location buttons stay usable.
            <div class="absolute inset-x-2 bottom-[4.5rem] z-[1001] mx-auto max-w-md rounded-xl bg-white/95 p-3 shadow-lg">
                <p class="text-sm font-semibold text-gray-900">
                    {move || match edit.get() {
                        Edit::Place(Draft { tree: Some(p), .. }) => format!("{} #{} · {}", i.t("Mover", "Move"), p.id, p.name),
                        _ => i.t("Árbol nuevo", "New tree").to_string(),
                    }}
                </p>
                <p class="mt-0.5 text-xs text-gray-600">
                    {move || match edit.get() {
                        Edit::Place(Draft { tree: Some(p), .. }) => {
                            let d = distance_m((p.lat, p.lon), center.get());
                            format!(
                                "{} {} {d:.1} m",
                                i.t("Mueva el mapa hasta que la cruz quede en la posición correcta; el árbol conserva su código.", "Move the map until the cross is on the right position; the tree keeps its code."),
                                i.t("Desplazamiento:", "Shift:"),
                            )
                        }
                        _ => i.t("Mueva el mapa hasta que la cruz quede donde está el árbol.", "Move the map until the cross is where the tree stands.").to_string(),
                    }}
                </p>
                <div class="mt-2 flex gap-2">
                    <button type="button" class=format!("{BTN} {BTN_PRIMARY}") on:click=confirm>
                        {move || i.t("Confirmar ubicación", "Confirm location")}
                    </button>
                    <button type="button" class=format!("{BTN} {BTN_SECONDARY}") on:click=cancel>
                        {move || i.t("Cancelar", "Cancel")}
                    </button>
                </div>
            </div>
        </Show>
    }
}

/// The editor or its result, in the map's side panel.
#[component]
pub fn EditPanel() -> impl IntoView {
    let i = I18n::use_ctx();
    let edit = EditCtx::use_ctx().edit;
    move || match edit.get() {
        Edit::Form(d) => view! { <RecordEditor draft=d /> }.into_any(),
        Edit::Sent(v) => {
            let id = v["id"].as_i64().unwrap_or_default();
            view! {
                <div class="rounded-xl border border-primary-200 bg-primary-50 p-4">
                    <p class="text-base font-semibold text-primary-800">
                        {move || if v["changed"].as_bool() == Some(true) {
                            format!("{} #{id}", i.t("Envío modificado", "Submission changed"))
                        } else {
                            format!("{} #{id}", i.t("Enviado para aprobación", "Sent for approval"))
                        }}
                    </p>
                    <p class="mt-1 text-sm text-gray-700">
                        {move || i.t(
                            "Queda pendiente hasta que se revise y apruebe desde el computador. El censo no cambia antes.",
                            "It stays pending until it is reviewed and approved from a computer. The census does not change before.",
                        )}
                    </p>
                    <button type="button" class=format!("mt-3 w-full {BTN} {BTN_PRIMARY}") on:click=move |_| edit.set(Edit::Off)>
                        {move || i.t("Listo", "Done")}
                    </button>
                </div>
            }
            .into_any()
        }
        _ => ().into_any(),
    }
}

/// The cross at the center of the map: it highlights the tree point under it and, while
/// choosing a location, marks it. Shown to everyone.
#[component]
pub fn Crosshair() -> impl IntoView {
    view! {
        <div class="pointer-events-none absolute left-1/2 top-1/2 z-[999] -translate-x-1/2 -translate-y-1/2" aria-hidden="true">
            <svg width="44" height="44" viewBox="0 0 56 56">
                <g stroke="white" stroke-width="5" stroke-linecap="round">
                    <path d="M28 4v16M28 36v16M4 28h16M36 28h16" />
                </g>
                <g stroke="#B91C1C" stroke-width="2.5" stroke-linecap="round">
                    <path d="M28 4v16M28 36v16M4 28h16M36 28h16" />
                </g>
            </svg>
        </div>
    }
}

/// The marks of the edit on the map: the tree being edited (ring) and a dashed line from
/// it to the crosshair (while moving it) or to the location chosen.
pub fn draw_overlay(layer: &Layer, edit: &Edit, center: (f64, f64)) {
    layer.clear_layers();
    let (draft, placing) = match edit {
        Edit::Place(d) => (d, true),
        Edit::Form(d) => (d, false),
        _ => return,
    };
    if let Some(p) = &draft.tree {
        layer.add_child(&L::circle_marker(
            &L::lat_lng(p.lat, p.lon),
            &to_js(&json!({ "interactive": false, "radius": 13, "color": "#F59E0B", "weight": 4, "fill": false })),
        ));
    }
    let target = if placing { Some(center) } else { draft.at };
    if let (Some(p), Some(t)) = (&draft.tree, target) {
        layer.add_child(&L::polyline(
            &to_js(&json!([[p.lat, p.lon], [t.0, t.1]])),
            &to_js(&json!({ "interactive": false, "color": "#B91C1C", "weight": 2, "dashArray": "6 6" })),
        ));
    }
    if let (false, Some((lat, lon))) = (placing, target) {
        layer.add_child(&L::circle_marker(
            &L::lat_lng(lat, lon),
            &to_js(&json!({ "interactive": false, "radius": 8, "color": "#FFFFFF", "weight": 2, "fillColor": "#B91C1C", "fillOpacity": 1 })),
        ));
    }
}

/// The editor's boxes as signals.
#[derive(Clone, Copy)]
struct Boxes {
    species_id: RwSignal<Option<i64>>,
    species_text: RwSignal<String>,
    common_name: RwSignal<String>,
    planting_site: RwSignal<String>,
    removal_reason: RwSignal<String>,
    measures: [RwSignal<String>; 4],
    hood_id: RwSignal<Option<i64>>,
    hood_text: RwSignal<String>,
    note: RwSignal<String>,
}

impl Boxes {
    fn new(v: &Values) -> Self {
        Boxes {
            species_id: RwSignal::new(v.species_id),
            species_text: RwSignal::new(v.species_text.clone()),
            common_name: RwSignal::new(v.common_name.clone()),
            planting_site: RwSignal::new(v.planting_site.clone()),
            removal_reason: RwSignal::new(v.removal_reason.clone()),
            measures: std::array::from_fn(|k| RwSignal::new(v.measures[k].clone())),
            hood_id: RwSignal::new(v.hood_id),
            hood_text: RwSignal::new(v.hood_text.clone()),
            note: RwSignal::new(v.note.clone()),
        }
    }
    fn set(&self, v: &Values) {
        self.species_id.set(v.species_id);
        self.species_text.set(v.species_text.clone());
        self.common_name.set(v.common_name.clone());
        self.planting_site.set(v.planting_site.clone());
        self.removal_reason.set(v.removal_reason.clone());
        for (s, m) in self.measures.iter().zip(&v.measures) {
            s.set(m.clone());
        }
        self.hood_id.set(v.hood_id);
        self.hood_text.set(v.hood_text.clone());
        self.note.set(v.note.clone());
    }
    fn values(&self) -> Values {
        Values {
            species_id: self.species_id.get_untracked(),
            species_text: self.species_text.get_untracked(),
            common_name: self.common_name.get_untracked(),
            planting_site: self.planting_site.get_untracked(),
            removal_reason: self.removal_reason.get_untracked(),
            measures: std::array::from_fn(|k| self.measures[k].get_untracked()),
            hood_id: self.hood_id.get_untracked(),
            hood_text: self.hood_text.get_untracked(),
            note: self.note.get_untracked(),
        }
    }
}

/// What a sent proposal says, over the boxes (filled from the census for an edit).
fn overlay_proposal(v: &mut Values, p: &Value) {
    let text = |k: &str| p[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(id) = p["species"].as_i64() {
        v.species_id = Some(id);
        v.species_text = text("species_name").unwrap_or_default();
    }
    if let Some(t) = text("common_name") {
        v.common_name = t;
    }
    if let Some(t) = text("planting_site") {
        v.planting_site = t;
    }
    if let Some(t) = text("removal_reason") {
        v.removal_reason = t;
    }
    for (k, (field, ..)) in MEASURES.iter().enumerate() {
        if let Some(x) = p[*field].as_f64() {
            v.measures[k] = fmt_num(x);
        }
    }
    v.note = text("note").unwrap_or_default();
}

/// An image the API serves only with the session (field photos), as an object URL for
/// an `<img>`; the caller revokes it.
pub(crate) async fn auth_image_url(auth: Auth, url: &str) -> Option<String> {
    let resp = auth.send(|b| b.build().map_err(|e| e.to_string()), url, "GET").await.ok()?;
    if !resp.ok() {
        return None;
    }
    let bytes = resp.binary().await.ok()?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes.as_slice()));
    let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

/// The pending proposals of the whole team (`fieldwork/open/`), for the yellow points.
pub async fn fetch_open(auth: Auth) -> Vec<Value> {
    auth.get_json(&format!("{API_BASE}/api/v1/fieldwork/open/"))
        .await
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

/// Open one of the author's proposals in the editor (it is fetched again: the list may
/// be old). `tree`: the tree it edits, when known.
pub fn open_proposal(auth: Auth, edit: RwSignal<Edit>, id: i64, tree: Option<Picked>) {
    spawn_local(async move {
        let Ok(p) = auth.get_json(&format!("{API_BASE}/api/v1/fieldwork/proposals/{id}/")).await else { return };
        if p["status"].as_str() != Some("PE") {
            return;
        }
        let tree = tree.or_else(|| {
            Some(Picked {
                id: p["record"].as_i64()?,
                name: p["species_name"].as_str().unwrap_or_default().to_string(),
                lat: p["tree_lat"].as_f64()?,
                lon: p["tree_lon"].as_f64()?,
            })
        });
        if let Some(d) = Draft::from_proposal(&p, tree) {
            edit.try_set(Edit::Form(d));
        }
    });
}

/// A proposal to show on the map (and maybe open in the editor), asked by another page
/// (Reports, "My submissions") just before going to the map. Session storage: it is
/// taken once.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MapRequest {
    pub id: i64,
    pub lat: f64,
    pub lon: f64,
    pub change: bool,
}

const MAP_REQUEST_KEY: &str = "uto.map.request";

fn session() -> Option<web_sys::Storage> {
    web_sys::window()?.session_storage().ok()?
}

pub fn request_map(r: MapRequest) {
    if let Some(store) = session() {
        let v = json!({"id": r.id, "lat": r.lat, "lon": r.lon, "change": r.change});
        let _ = store.set_item(MAP_REQUEST_KEY, &v.to_string());
    }
}

pub fn take_map_request() -> Option<MapRequest> {
    let store = session()?;
    let raw = store.get_item(MAP_REQUEST_KEY).ok()??;
    let _ = store.remove_item(MAP_REQUEST_KEY);
    let v: Value = serde_json::from_str(&raw).ok()?;
    Some(MapRequest {
        id: v["id"].as_i64()?,
        lat: v["lat"].as_f64()?,
        lon: v["lon"].as_f64()?,
        change: v["change"].as_bool().unwrap_or(false),
    })
}

/// The census values as the editor's boxes show them.
fn values_from_current(cur: &Value) -> Values {
    let text = |k: &str| cur[k].as_str().unwrap_or_default().to_string();
    Values {
        species_id: cur["species"].as_i64(),
        species_text: text("species_name"),
        common_name: text("common_name"),
        planting_site: text("planting_site"),
        removal_reason: String::new(),
        measures: std::array::from_fn(|k| cur[MEASURES[k].0].as_f64().map(fmt_num).unwrap_or_default()),
        ..Values::default()
    }
}

/// A typed number: `Ok(None)` when empty, `Err` when not a positive number. Comma or dot.
fn parse_number(s: &str) -> Result<Option<f64>, ()> {
    let t = s.trim().replace(',', ".");
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<f64>().ok().filter(|v| *v > 0.0 && v.is_finite()).map(Some).ok_or(())
}

/// The fields to send: for a new tree every value given; for an edit only what differs
/// from the census (`cur`). `Err` names the measurement that is not a number.
fn changed_fields(kind: Kind, v: &Values, cur: Option<&Value>) -> Result<Vec<(&'static str, String)>, &'static str> {
    let mut out = Vec::new();
    let differs = |key: &str, now: &str| match cur {
        Some(c) => c[key].as_str().unwrap_or_default() != now,
        None => !now.is_empty(),
    };
    if let Some(id) = v.species_id
        && cur.is_none_or(|c| c["species"].as_i64() != Some(id))
    {
        out.push(("species", id.to_string()));
    }
    let name = v.common_name.trim();
    if !name.is_empty() && differs("common_name", name) {
        out.push(("common_name", name.to_string()));
    }
    if !v.planting_site.is_empty() && differs("planting_site", &v.planting_site) {
        out.push(("planting_site", v.planting_site.clone()));
    }
    for (k, (field, ..)) in MEASURES.iter().enumerate() {
        let typed = parse_number(&v.measures[k]).map_err(|_| *field)?;
        let Some(x) = typed else { continue };
        let now = cur.and_then(|c| c[*field].as_f64());
        if now.is_none_or(|n| (n - x).abs() > 1e-6) {
            out.push((*field, x.to_string()));
        }
    }
    if kind == Kind::Edit && !v.removal_reason.is_empty() {
        out.push(("removal_reason", v.removal_reason.clone()));
    }
    if kind == Kind::New
        && let Some(h) = v.hood_id
    {
        out.push(("neighborhood", h.to_string()));
    }
    Ok(out)
}

/// The record editor: one module per group of values, as vertical blocks; the boxes come
/// filled with what the census says, a changed box is marked, and only the changes are
/// sent, with the photo and the comment.
#[component]
pub fn RecordEditor(draft: Draft) -> impl IntoView {
    let i = I18n::use_ctx();
    let auth = Auth::use_ctx();
    let edit = EditCtx::use_ctx().edit;
    let kind = draft.kind;
    let is_new = kind == Kind::New;
    let boxes = Boxes::new(&draft.values);
    let current = RwSignal::new(draft.current.clone());
    let filled = RwSignal::new(draft.filled);
    let file: StoredValue<Option<web_sys::File>, LocalStorage> = StoredValue::new_local(draft.photo.clone());
    let preview = RwSignal::new(draft.photo.as_ref().and_then(|f| web_sys::Url::create_object_url_with_blob(f).ok()));
    let error = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    // Changing a sent proposal: the photo it has stays unless removed or replaced.
    let kept_photo = RwSignal::new(draft.photo.is_none() && draft.proposal.as_ref().is_some_and(|p| p["has_photo"].as_bool() == Some(true)));
    let changing = draft.proposal_id();
    let draft = StoredValue::new(draft);
    if let (Some(id), true) = (changing, kept_photo.get_untracked()) {
        spawn_local(async move {
            let url = format!("{API_BASE}/api/v1/fieldwork/proposals/{id}/photo/");
            let shown = auth_image_url(auth, &url).await;
            // Only if the author has not changed the photo meanwhile.
            if kept_photo.try_get_untracked() == Some(true) && preview.try_get_untracked() == Some(None) {
                preview.try_set(shown);
            } else if let Some(u) = shown {
                let _ = web_sys::Url::revoke_object_url(&u);
            }
        });
    }
    // Open at the top of the panel (it keeps the scroll of the tree sheet otherwise).
    let root = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(parent) = root.get().and_then(|el| el.parent_element()) {
            parent.set_scroll_top(0);
        }
    });

    // What the census says today, once per edit (kept in the draft while moving the tree).
    if let (Kind::Edit, None, Some(t)) = (kind, current.get_untracked(), draft.with_value(|d| d.tree.clone())) {
        spawn_local(async move {
            match auth.get_json(&format!("{API_BASE}/api/v1/fieldwork/current/{}/", t.id)).await {
                Ok(v) => {
                    if !filled.get_untracked() {
                        let mut values = values_from_current(&v);
                        if let Some(p) = draft.with_value(|d| d.proposal.clone()) {
                            overlay_proposal(&mut values, &p);
                        }
                        boxes.set(&values);
                        filled.try_set(true);
                    }
                    current.try_set(Some(v));
                }
                Err(e) if e == "401" => {}
                Err(_) => {
                    error.try_set(Some(i.t("No se pudieron cargar los datos actuales del árbol.", "Could not load the tree's current data.").into()));
                }
            }
        });
    }

    let species = LocalResource::new(move || async move {
        fetch_all_species()
            .await
            .map(|all| {
                all.iter()
                    .map(|s| {
                        let label = match &s.common_name {
                            Some(c) if !c.is_empty() => format!("{} ({c})", s.scientific_name),
                            _ => s.scientific_name.clone(),
                        };
                        Choice::new(s.id, label)
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    let hoods = LocalResource::new(move || async move {
        if !is_new {
            return Vec::new();
        }
        auth.get_json(&format!("{API_BASE}/api/v1/fieldwork/neighborhoods/"))
            .await
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|n| {
                let name = n["name"].as_str()?;
                let comuna = n["comuna"].as_str().unwrap_or_default();
                Some(Choice::new(n["id"].as_i64()?, format!("{name} ({comuna})")))
            })
            .collect()
    });

    // The current value of a field, as text ("" when unknown or a new tree).
    let cur_text = move |key: &'static str| -> String {
        current.with(|c| match c.as_ref().map(|c| &c[key]) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.as_f64().map(fmt_num).unwrap_or_default(),
            _ => String::new(),
        })
    };
    // A box differs from the census (edits) or has a value (new tree).
    let text_changed = move |key: &'static str, s: RwSignal<String>| {
        move || {
            let v = s.get();
            let v = v.trim();
            if is_new {
                return !v.is_empty();
            }
            filled.get() && !v.is_empty() && v != cur_text(key)
        }
    };
    let measure_changed = move |k: usize| {
        move || {
            let typed = parse_number(&boxes.measures[k].get()).ok().flatten();
            let now = current.with(|c| c.as_ref().and_then(|c| c[MEASURES[k].0].as_f64()));
            match (typed, now) {
                (Some(t), Some(n)) => (t - n).abs() > 1e-6,
                (Some(_), None) => true,
                _ => false,
            }
        }
    };
    let species_changed = move || match (boxes.species_id.get(), current.with(|c| c.as_ref().and_then(|c| c["species"].as_i64()))) {
        (Some(s), Some(n)) => s != n,
        (Some(_), None) => true,
        _ => false,
    };
    let taxonomy_changed = move || species_changed() || text_changed("common_name", boxes.common_name)();
    let state_changed = move || !boxes.removal_reason.get().is_empty();
    let measures_changed = move || (0..4).any(|k| measure_changed(k)());
    let at = draft.with_value(|d| d.at);
    let geo_changed = move || (!is_new && at.is_some()) || text_changed("planting_site", boxes.planting_site)() || boxes.hood_id.get().is_some();
    let note_changed = move || !boxes.note.get().trim().is_empty();
    let photo_changed = move || preview.get().is_some();
    let n_changes = move || {
        [photo_changed(), taxonomy_changed(), state_changed(), measures_changed(), geo_changed(), note_changed()]
            .iter()
            .filter(|c| **c)
            .count()
    };

    let on_photo = move |ev: leptos::ev::Event| {
        let input = event_target::<web_sys::HtmlInputElement>(&ev);
        let Some(f) = input.files().and_then(|f| f.get(0)) else { return };
        if f.size() > MAX_PHOTO_BYTES {
            error.set(Some(i.t("La foto pesa más de 15 MB.", "The photo is larger than 15 MB.").into()));
            return;
        }
        error.set(None);
        if let Some(old) = preview.get_untracked() {
            let _ = web_sys::Url::revoke_object_url(&old);
        }
        preview.set(web_sys::Url::create_object_url_with_blob(&f).ok());
        file.set_value(Some(f));
        kept_photo.set(false);
        input.set_value(""); // choosing the same file again still fires
    };
    let drop_photo = move |_| {
        if let Some(old) = preview.get_untracked() {
            let _ = web_sys::Url::revoke_object_url(&old);
        }
        preview.set(None);
        file.set_value(None);
        kept_photo.set(false);
    };
    on_cleanup(move || {
        if let Some(url) = preview.try_get_untracked().flatten() {
            let _ = web_sys::Url::revoke_object_url(&url);
        }
    });

    // Keep what was typed while the map is used to choose the location.
    let place = move |_| {
        let mut d = draft.get_value();
        d.values = boxes.values();
        d.filled = filled.get_untracked();
        d.current = current.get_untracked();
        d.photo = file.get_value();
        if let Some(p) = d.proposal.as_mut() {
            p["has_photo"] = Value::Bool(kept_photo.get_untracked());
        }
        edit.set(Edit::Place(d));
    };

    let send = move |_| {
        let d = draft.get_value();
        let v = boxes.values();
        let photo = file.get_value();
        if is_new && v.species_id.is_none() {
            error.set(Some(i.t("Elija la especie de la lista (módulo Taxonomía).", "Choose the species from the list (Taxonomy module).").into()));
            return;
        }
        if is_new && v.hood_id.is_none() && !v.hood_text.trim().is_empty() {
            error.set(Some(i.t(
                "Elija el barrio de la lista o deje la casilla vacía para tomarlo del punto.",
                "Choose the barrio from the list, or leave it empty to take it from the point.",
            ).into()));
            return;
        }
        if !is_new && v.species_id.is_none() && !v.species_text.trim().is_empty() {
            error.set(Some(i.t("Elija la especie de la lista o deje la que estaba.", "Choose the species from the list, or keep the one it had.").into()));
            return;
        }
        let cur = current.get_untracked();
        let changes = match changed_fields(kind, &v, cur.as_ref()) {
            Ok(c) => c,
            Err(_) => {
                error.set(Some(i.t("Las mediciones deben ser números mayores que cero.", "Measurements must be numbers greater than zero.").into()));
                return;
            }
        };
        let moved = if is_new { false } else { d.at.is_some() };
        let keeps_photo = kept_photo.get_untracked();
        if !is_new && changes.is_empty() && !moved && photo.is_none() && !keeps_photo && v.note.trim().is_empty() {
            error.set(Some(i.t("No hay cambios: modifique algún dato, agregue una foto o un comentario.", "Nothing changed: edit a value, add a photo or a comment.").into()));
            return;
        }
        error.set(None);
        sending.set(true);
        // A sent proposal is replaced by what the editor holds now (its kind and tree stay).
        let mut fields: Vec<(&'static str, String)> = Vec::new();
        if changing.is_none() {
            fields.push(("client_id", d.client_id.clone()));
            fields.push(("kind", kind.code().to_string()));
            if let Some(t) = &d.tree {
                fields.push(("record", t.id.to_string()));
            }
        } else if photo.is_none() && !keeps_photo {
            fields.push(("remove_photo", "true".to_string()));
        }
        fields.extend(changes);
        if let Some((lat, lon)) = d.at {
            fields.push(("latitude", format!("{lat:.7}")));
            fields.push(("longitude", format!("{lon:.7}")));
        }
        fields.push(("note", v.note.trim().to_string()));
        spawn_local(async move {
            let (url, method) = match changing {
                Some(id) => (format!("{API_BASE}/api/v1/fieldwork/proposals/{id}/"), "PUT"),
                None => (format!("{API_BASE}/api/v1/fieldwork/proposals/"), "POST"),
            };
            let result = auth
                .send(
                    |b| {
                        let form = web_sys::FormData::new().map_err(|_| "FormData".to_string())?;
                        for (k, v) in &fields {
                            form.append_with_str(k, v).map_err(|_| "FormData".to_string())?;
                        }
                        if let Some(photo) = &photo {
                            form.append_with_blob_and_filename("photo", photo, &photo.name())
                                .map_err(|_| "FormData".to_string())?;
                        }
                        b.body(form).map_err(|e| e.to_string())
                    },
                    &url,
                    method,
                )
                .await;
            sending.try_set(false);
            match result {
                Ok(resp) => {
                    let status = resp.status();
                    let mut v = resp.json::<Value>().await.unwrap_or(Value::Null);
                    if status == 201 || status == 200 {
                        if changing.is_some() {
                            v["changed"] = Value::Bool(true);
                        }
                        edit.try_set(Edit::Sent(v));
                    } else if status == 409 {
                        error.try_set(Some(i.t(
                            "Ya fue revisado: no se puede cambiar. Mírelo en Reportes.",
                            "It was already reviewed: it can no longer change. See it in Reports.",
                        ).into()));
                    } else if status == 403 {
                        error.try_set(Some(i.t("Su usuario no tiene permiso para enviar ediciones.", "Your user may not send edits.").into()));
                    } else {
                        error.try_set(Some(field_errors(&v, status)));
                    }
                }
                Err(e) if e == "401" => {} // session closed: the page shows the login
                Err(_) => {
                    error.try_set(Some(
                        i.t(
                            "No se pudo enviar. Revise la conexión y vuelva a pulsar Enviar: no se duplicará.",
                            "Could not send. Check the connection and press Send again: it will not be duplicated.",
                        )
                        .into(),
                    ));
                }
            }
        });
    };

    let (tree, at) = draft.with_value(|d| (d.tree.clone(), d.at));
    let header = match &tree {
        Some(t) => format!("#{} · {}", t.id, t.name),
        None => String::new(),
    };
    let where_now = tree.as_ref().map(|t| (t.lat, t.lon));
    let input_class = move |changed: bool| if changed { INPUT_CHANGED } else { INPUT };
    let was = move |key: &'static str| {
        move || {
            let t = cur_text(key);
            (!is_new && !t.is_empty()).then(|| view! { <p class=HINT>{format!("{} {}", i.t("Actual:", "Now:"), t.replace('_', " "))}</p> })
        }
    };

    view! {
        <div node_ref=root class="-mx-1 space-y-3 pb-2">
            <div class="px-1">
                <p class="text-xs font-semibold uppercase tracking-wider text-primary-700">
                    {move || match (changing, is_new) {
                        (Some(id), _) => format!("{} #{id}", i.t("Modificar envío", "Change submission")),
                        (None, true) => i.t("Árbol nuevo", "New tree").to_string(),
                        (None, false) => i.t("Editar registro", "Edit record").to_string(),
                    }}
                </p>
                <p class="text-base font-semibold leading-snug text-gray-900">{header}</p>
                <p class="mt-0.5 text-xs text-gray-500">
                    {move || i.t(
                        "Cambie solo lo necesario. Se envía para aprobación; el censo no cambia antes.",
                        "Change only what is needed. It is sent for approval; the census does not change before.",
                    )}
                </p>
            </div>

            <Module title=("Foto", "Photo") icon=ICON_CAMERA changed=Signal::derive(photo_changed) open=true>
                {move || preview.get().map(|src| view! {
                    <div class="relative">
                        <img src=src class="max-h-56 w-full rounded-lg border border-gray-200 object-cover" alt="" />
                        <button type="button" on:click=drop_photo
                            class="absolute right-2 top-2 rounded-full bg-white/90 px-2 py-0.5 text-xs font-semibold text-gray-800 shadow">
                            {move || i.t("Quitar", "Remove")}
                        </button>
                    </div>
                })}
                <div class="flex gap-2">
                    // The native file button speaks the browser's language: styled labels.
                    <label class=format!("{BTN} {BTN_SECONDARY} cursor-pointer")>
                        <svg class="h-5 w-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d=ICON_CAMERA /><circle cx="12" cy="13" r="3" /></svg>
                        {move || i.t("Cámara", "Camera")}
                        <input type="file" accept="image/*" capture="environment" class="sr-only" on:change=on_photo />
                    </label>
                    <label class=format!("{BTN} {BTN_SECONDARY} cursor-pointer")>
                        <svg class="h-5 w-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d=ICON_GALLERY /><circle cx="9" cy="9" r="1.5" /></svg>
                        {move || i.t("Galería", "Gallery")}
                        <input type="file" accept="image/*" class="sr-only" on:change=on_photo />
                    </label>
                </div>
                <p class=HINT>{move || i.t(
                    "Galería: use una foto ya tomada con la cámara del celular (con sus ajustes o filtros).",
                    "Gallery: use a photo already taken with the phone's camera (with its settings or filters).",
                )}</p>
            </Module>

            <Module title=("Taxonomía", "Taxonomy") icon=ICON_LEAF changed=Signal::derive(taxonomy_changed) open=is_new>
                <div>
                    <span class=LABEL>{move || if is_new { i.t("Especie (obligatoria)", "Species (required)") } else { i.t("Especie", "Species") }}</span>
                    <Autocomplete
                        choices=Signal::derive(move || species.get().unwrap_or_default())
                        text=boxes.species_text
                        selected=boxes.species_id
                        placeholder=("Escriba para buscar, p. ej. Tabebuia", "Type to search, e.g. Tabebuia")
                    />
                    {was("species_name")}
                </div>
                <label class="block">
                    <span class=LABEL>{move || i.t("Nombre común", "Common name")}</span>
                    <input type="text" class=move || input_class(text_changed("common_name", boxes.common_name)())
                        prop:value=move || boxes.common_name.get() on:input=move |ev| boxes.common_name.set(event_target_value(&ev)) />
                    {was("common_name")}
                </label>
            </Module>

            <Show when=move || !is_new>
                <Module title=("Estado", "State") icon=ICON_PULSE changed=Signal::derive(state_changed) open=false>
                    <div class="grid grid-cols-2 gap-2">
                        <button type="button"
                            class=move || choice_class(boxes.removal_reason.with(String::is_empty), false)
                            on:click=move |_| boxes.removal_reason.set(String::new())>
                            {move || i.t("Sigue en pie", "Still standing")}
                        </button>
                        <button type="button"
                            class=move || choice_class(!boxes.removal_reason.with(String::is_empty), true)
                            on:click=move |_| if boxes.removal_reason.with_untracked(String::is_empty) { boxes.removal_reason.set("OT".into()) }>
                            {move || i.t("Ya no existe", "No longer exists")}
                        </button>
                    </div>
                    <Show when=move || !boxes.removal_reason.with(String::is_empty)>
                        <div>
                            <span class=LABEL>{move || i.t("Motivo", "Reason")}</span>
                            <div class="flex flex-wrap gap-2">
                                {REMOVAL_REASONS.iter().map(|&(code, es, en)| view! {
                                    <button type="button"
                                        class=move || format!("rounded-full border px-3 py-1.5 text-sm {}", if boxes.removal_reason.get() == code { "border-red-600 bg-red-600 text-white" } else { "border-gray-300 bg-white text-gray-700" })
                                        on:click=move |_| boxes.removal_reason.set(code.into())>
                                        {move || i.t(es, en)}
                                    </button>
                                }).collect_view()}
                            </div>
                            <p class="mt-2 rounded-lg bg-red-50 p-2 text-xs text-red-800">{move || i.t(
                                "Al aprobarse, el árbol sale del mapa; sus datos se conservan. Explique en Comentarios qué vio.",
                                "Once approved, the tree leaves the map; its data are kept. Explain in Comments what you saw.",
                            )}</p>
                        </div>
                    </Show>
                </Module>
            </Show>

            <Module title=("Mediciones", "Measurements") icon=ICON_RULER changed=Signal::derive(measures_changed) open=false>
                <div class="grid grid-cols-2 gap-2">
                    {MEASURES.iter().enumerate().map(|(k, &(key, es, en, unit))| {
                        let s = boxes.measures[k];
                        view! {
                            <label class="block">
                                <span class=LABEL>{move || format!("{} ({unit})", i.t(es, en))}</span>
                                <input type="text" inputmode="decimal" class=move || input_class(measure_changed(k)())
                                    placeholder="—"
                                    prop:value=move || s.get() on:input=move |ev| s.set(event_target_value(&ev)) />
                                {was(key)}
                            </label>
                        }
                    }).collect_view()}
                </div>
                <p class=HINT>{move || i.t(
                    "Cada medida nueva se guarda con la fecha de hoy; las anteriores quedan en el historial.",
                    "Each new measurement is saved with today's date; the previous ones stay in the history.",
                )}</p>
            </Module>

            <Module title=("Geografía", "Geography") icon=ICON_PIN changed=Signal::derive(geo_changed) open=is_new>
                <div class="rounded-lg bg-gray-50 p-2 text-sm">
                    <p class="font-mono text-xs text-gray-700">
                        {match at.or(where_now) {
                            Some((lat, lon)) => format!("{lat:.6}, {lon:.6}"),
                            None => "—".to_string(),
                        }}
                    </p>
                    {match (where_now, at) {
                        (Some(w), Some(a)) => Some(view! {
                            <p class="text-xs font-medium text-amber-800">{move || format!("{} {:.1} m", i.t("Se mueve", "Moves"), distance_m(w, a))}</p>
                        }),
                        _ => None,
                    }}
                </div>
                <button type="button" class=format!("{BTN} {BTN_SECONDARY} w-full") on:click=place>
                    <svg class="h-5 w-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M12 3v18M3 12h18" /></svg>
                    {move || if is_new { i.t("Ajustar en el mapa", "Adjust on the map") } else { i.t("Mover en el mapa", "Move on the map") }}
                </button>
                <label class="block">
                    <span class=LABEL>{move || i.t("Emplazamiento", "Planting site")}</span>
                    <select class=move || input_class(text_changed("planting_site", boxes.planting_site)())
                        on:change=move |ev| boxes.planting_site.set(event_target_value(&ev))>
                        <option value="" selected=move || boxes.planting_site.with(String::is_empty)>{move || i.t("Sin dato", "Unknown")}</option>
                        {PLANTING_SITES.iter().map(|&(code, es, en)| view! {
                            <option value=code selected=move || boxes.planting_site.get() == code>{move || i.t(es, en)}</option>
                        }).collect_view()}
                    </select>
                </label>
                <Show when=move || is_new>
                    <div>
                        <span class=LABEL>{move || i.t("Barrio (opcional)", "Barrio (optional)")}</span>
                        <Autocomplete
                            choices=Signal::derive(move || hoods.get().unwrap_or_default())
                            text=boxes.hood_text
                            selected=boxes.hood_id
                            placeholder=("Vacío: se toma del punto", "Empty: taken from the point")
                        />
                    </div>
                </Show>
                {was("neighborhood")}
            </Module>

            <Module title=("Comentarios", "Comments") icon=ICON_NOTE changed=Signal::derive(note_changed) open=false>
                <textarea rows="3" class=INPUT
                    placeholder=move || i.t("Estado sanitario, poda, daños, lo que observe…", "Health, pruning, damage, anything you see…")
                    prop:value=move || boxes.note.get() on:input=move |ev| boxes.note.set(event_target_value(&ev))></textarea>
            </Module>

            {move || error.get().map(|e| view! { <p class="rounded-lg bg-red-50 p-2 text-sm text-red-800">{e}</p> })}

            // Always at hand at the bottom of the panel.
            <div class="sticky bottom-0 -mx-1 border-t border-gray-200 bg-white/95 px-1 pt-2 backdrop-blur">
                <div class="flex gap-2">
                    <button type="button" class=format!("{BTN} {BTN_SECONDARY}") disabled=move || sending.get() on:click=move |_| edit.set(Edit::Off)>
                        {move || i.t("Cancelar", "Cancel")}
                    </button>
                    <button type="button" class=format!("{BTN} {BTN_PRIMARY} flex-[2]") disabled=move || sending.get() on:click=send>
                        {move || if sending.get() {
                            i.t("Enviando…", "Sending…").to_string()
                        } else if changing.is_some() {
                            i.t("Guardar cambios", "Save changes").to_string()
                        } else {
                            match n_changes() {
                                0 => i.t("Enviar", "Send").to_string(),
                                n => format!("{} ({n})", i.t("Enviar para aprobación", "Send for approval")),
                            }
                        }}
                    </button>
                </div>
            </div>
        </div>
    }
}

fn choice_class(on: bool, danger: bool) -> &'static str {
    match (on, danger) {
        (true, false) => "rounded-lg border-2 border-primary-600 bg-primary-50 px-3 py-2.5 text-sm font-semibold text-primary-800",
        (true, true) => "rounded-lg border-2 border-red-600 bg-red-50 px-3 py-2.5 text-sm font-semibold text-red-800",
        (false, _) => "rounded-lg border border-gray-300 bg-white px-3 py-2.5 text-sm text-gray-700",
    }
}

const ICON_CAMERA: &str = "M3 9a2 2 0 012-2h.93a2 2 0 001.66-.9l.82-1.2A2 2 0 0110.07 4h3.86a2 2 0 011.66.9l.82 1.2a2 2 0 001.66.9H19a2 2 0 012 2v9a2 2 0 01-2 2H5a2 2 0 01-2-2V9z";
const ICON_GALLERY: &str = "M4 5h16a1 1 0 011 1v12a1 1 0 01-1 1H4a1 1 0 01-1-1V6a1 1 0 011-1zM3 16l5-5 4 4 3-3 6 6";
const ICON_LEAF: &str = "M5 19c0-8 5-13 14-14-1 9-6 14-14 14zM5 19l7-7";
const ICON_PULSE: &str = "M3 12h4l2-6 4 12 2-6h6";
const ICON_RULER: &str = "M3 17L17 3l4 4L7 21zM7 13l2 2M10 10l2 2M13 7l2 2";
const ICON_PIN: &str = "M12 21s-7-6.2-7-11a7 7 0 0114 0c0 4.8-7 11-7 11zM12 12.5a2.5 2.5 0 100-5 2.5 2.5 0 000 5z";
const ICON_NOTE: &str = "M5 4h14v12l-4 4H5zM15 20v-4h4M8 9h8M8 13h5";

/// One block of the editor: a header (icon, title, "changed" mark) that opens and closes
/// it, and its boxes.
#[component]
fn Module(
    /// (Spanish, English)
    title: (&'static str, &'static str),
    icon: &'static str,
    changed: Signal<bool>,
    open: bool,
    children: Children,
) -> impl IntoView {
    let i = I18n::use_ctx();
    view! {
        <details open=open class="group rounded-xl border border-gray-200 bg-white shadow-sm">
            <summary class="flex cursor-pointer list-none select-none items-center gap-3 px-3 py-3 [&::-webkit-details-marker]:hidden">
                <span class="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-primary-50 text-primary-700">
                    <svg class="h-5 w-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d=icon /></svg>
                </span>
                <span class="flex-1 font-semibold text-gray-900">{move || i.t(title.0, title.1)}</span>
                <Show when=move || changed.get()>
                    <span class="rounded-full bg-amber-100 px-2 py-0.5 text-xs font-medium text-amber-800">{move || i.t("Cambio", "Changed")}</span>
                </Show>
                <svg class="h-4 w-4 text-gray-400 transition-transform group-open:rotate-180" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 9l6 6 6-6" /></svg>
            </summary>
            <div class="space-y-3 border-t border-gray-100 p-3">{children()}</div>
        </details>
    }
}

/// One option of an `Autocomplete`, with its label folded for matching.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Choice {
    id: i64,
    label: String,
    key: String,
}

impl Choice {
    pub(crate) fn new(id: i64, label: String) -> Self {
        let key = fold(&label);
        Choice { id, label, key }
    }
}

/// Lowercase, without accents, single spaces: "Ibagué  Centro" → "ibague centro".
fn fold(s: &str) -> String {
    let mapped: String = s
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            c => c,
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How well `key` matches the typed `q` (both folded); lower is better, `None` no match.
/// Whole prefix, then a word's prefix, then anywhere, then the letters in order (typos
/// of missing letters: "sn jrge" finds "san jorge").
fn score(key: &str, q: &str) -> Option<usize> {
    if q.is_empty() {
        return None;
    }
    if key.starts_with(q) {
        return Some(0);
    }
    if key.split(' ').any(|w| w.starts_with(q)) {
        return Some(1);
    }
    if key.contains(q) {
        return Some(2);
    }
    let mut chars = key.chars();
    let mut gaps = 0;
    for c in q.chars().filter(|c| *c != ' ') {
        let mut skipped = 0;
        loop {
            match chars.next() {
                Some(k) if k == c => break,
                Some(_) => skipped += 1,
                None => return None,
            }
        }
        gaps += skipped;
    }
    Some(3 + gaps)
}

/// The `n` choices most similar to `q`.
fn rank(choices: &[Choice], q: &str, n: usize) -> Vec<Choice> {
    let q = fold(q);
    let mut hits: Vec<(usize, &Choice)> = choices.iter().filter_map(|c| score(&c.key, &q).map(|s| (s, c))).collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.label.len().cmp(&b.1.label.len())).then(a.1.label.cmp(&b.1.label)));
    hits.into_iter().take(n).map(|(_, c)| c.clone()).collect()
}

/// A text box that lists, as the user types, the choices most similar to the text; picking
/// one sets `selected`. Typing again clears it.
#[component]
pub(crate) fn Autocomplete(
    choices: Signal<Vec<Choice>>,
    text: RwSignal<String>,
    selected: RwSignal<Option<i64>>,
    /// (Spanish, English)
    placeholder: (&'static str, &'static str),
) -> impl IntoView {
    let i = I18n::use_ctx();
    let open = RwSignal::new(false);
    let options = Memo::new(move |_| {
        let q = text.get();
        if selected.get().is_some() {
            return Vec::new();
        }
        choices.with(|c| rank(c, &q, 8))
    });
    view! {
        <div class="relative">
            <input
                type="text"
                autocomplete="off"
                class=move || format!("{INPUT} {}", if selected.get().is_some() { "border-primary-500 bg-primary-50" } else { "" })
                placeholder=move || i.t(placeholder.0, placeholder.1)
                prop:value=move || text.get()
                on:input=move |ev| {
                    text.set(event_target_value(&ev));
                    selected.set(None);
                    open.set(true);
                }
                on:focus=move |_| open.set(true)
                on:blur=move |_| open.set(false)
            />
            <Show when=move || open.get() && !options.with(Vec::is_empty)>
                <ul class="absolute inset-x-0 bottom-full z-10 mb-1 max-h-60 overflow-y-auto rounded-lg border border-gray-200 bg-white shadow-lg">
                    {move || options.get().into_iter().map(|c| {
                        let (id, label) = (c.id, c.label.clone());
                        view! {
                            <li
                                class="cursor-pointer px-3 py-2 text-sm text-gray-800 active:bg-primary-50 hover:bg-primary-50"
                                // mousedown, before the box's blur closes the list.
                                on:mousedown=move |ev| {
                                    ev.prevent_default();
                                    text.set(label.clone());
                                    selected.set(Some(id));
                                    open.set(false);
                                }
                            >
                                {c.label}
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </Show>
        </div>
    }
}

/// The server's validation messages, one per line.
pub(crate) fn field_errors(v: &Value, status: u16) -> String {
    let Some(obj) = v.as_object() else { return format!("Error {status}") };
    let lines: Vec<String> = obj
        .values()
        .flat_map(|m| match m {
            Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            Value::String(s) => vec![s.clone()],
            _ => vec![],
        })
        .collect();
    if lines.is_empty() { format!("Error {status}") } else { lines.join(" ") }
}

/// A random UUID v4: `crypto.randomUUID()` where the browser has it (https), else built
/// from `Math.random`.
fn new_client_id() -> String {
    let from_crypto = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"crypto".into()).ok())
        .and_then(|c| {
            let f = js_sys::Reflect::get(&c, &"randomUUID".into()).ok()?.dyn_into::<js_sys::Function>().ok()?;
            f.call0(&c).ok()?.as_string()
        });
    from_crypto.unwrap_or_else(|| {
        let mut b = [0u8; 16];
        for x in b.iter_mut() {
            *x = (js_sys::Math::random() * 256.0) as u8;
        }
        uuid_from_bytes(b)
    })
}

fn uuid_from_bytes(mut b: [u8; 16]) -> String {
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// Distance in meters between two (lat, lon) points (haversine).
pub(crate) fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let r = 6_371_000.0_f64;
    let (la1, la2) = (a.0.to_radians(), b.0.to_radians());
    let dla = la2 - la1;
    let dlo = (b.1 - a.1).to_radians();
    let h = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
    2.0 * r * h.sqrt().asin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_has_version_and_variant() {
        let id = uuid_from_bytes([0xff; 16]);
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
    }

    #[test]
    fn distance_of_a_short_shift() {
        // 0.0001° of latitude ≈ 11.1 m.
        let d = distance_m((4.4389, -75.2322), (4.4390, -75.2322));
        assert!((d - 11.1).abs() < 0.2, "{d}");
    }

    #[test]
    fn ranks_by_similarity_without_accents() {
        let c = vec![
            Choice::new(1, "San Jorge (Comuna 9)".into()),
            Choice::new(2, "Jordán (Comuna 9)".into()),
            Choice::new(3, "Belén (Comuna 1)".into()),
        ];
        let ids = |q: &str| rank(&c, q, 8).iter().map(|x| x.id).collect::<Vec<_>>();
        assert_eq!(ids("jor"), vec![2, 1]); // prefix first, then a word's prefix
        assert_eq!(ids("belen"), vec![3]); // accents ignored
        assert_eq!(ids("sn jrge"), vec![1]); // letters in order
        assert!(ids("xyz").is_empty());
        assert!(ids("").is_empty());
    }

    #[test]
    fn edit_sends_only_what_changed() {
        let cur = json!({"species": 7, "species_name": "Tabebuia rosea", "common_name": "Ocobo",
            "planting_site": "SW", "dbh_cm": 30.0, "total_height_m": 9.0, "trunk_height_m": null, "crown_diameter_m": null});
        let mut v = values_from_current(&cur);
        assert_eq!(v.measures[0], "30");
        assert!(changed_fields(Kind::Edit, &v, Some(&cur)).unwrap().is_empty());
        v.measures[0] = "35,5".into(); // comma as decimal mark
        v.measures[3] = "6".into();
        v.removal_reason = "FE".into();
        let got = changed_fields(Kind::Edit, &v, Some(&cur)).unwrap();
        assert_eq!(got, vec![("dbh_cm", "35.5".to_string()), ("crown_diameter_m", "6".to_string()), ("removal_reason", "FE".to_string())]);
        v.measures[1] = "alto".into();
        assert_eq!(changed_fields(Kind::Edit, &v, Some(&cur)), Err("total_height_m"));
    }

    #[test]
    fn new_tree_sends_every_value_given() {
        let v = Values { species_id: Some(3), planting_site: "PA".into(), hood_id: Some(9), removal_reason: "FE".into(), ..Values::default() };
        let got = changed_fields(Kind::New, &v, None).unwrap();
        assert_eq!(got, vec![("species", "3".to_string()), ("planting_site", "PA".to_string()), ("neighborhood", "9".to_string())]);
    }

    #[test]
    fn server_errors_are_joined() {
        let v = json!({"location": ["No barrio contains this location."], "photo": ["No file was submitted."]});
        let text = field_errors(&v, 400);
        assert!(text.contains("No barrio") && text.contains("No file"));
        assert_eq!(field_errors(&Value::Null, 500), "Error 500");
    }
}

