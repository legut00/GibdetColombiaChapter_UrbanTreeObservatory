//! Reports page: the tray of field changes awaiting approval (`fieldwork/review/`).
//!
//! Proposals sent from the map (a record edit, a new tree; moves and photos from the first
//! version) stay pending until a reviewer approves them here. Before approving, the
//! reviewer can add or change the photo, drag the proposed point on a small map, edit the
//! note and, in edits and new trees, correct each proposed value, shown next to what the
//! census says today; approving writes the change to the census, rejecting leaves the
//! census as it was. Approved and rejected proposals are read-only.

use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::api::API_BASE;
use crate::auth::Auth;
use crate::i18n::I18n;
use crate::interop::leaflet::{self as L, LMap, Layer};
use crate::interop::{to_js, when_connected};

use super::map_edit::{Autocomplete, Choice, MEASURES, MapRequest, REMOVAL_REASONS, distance_m, field_errors, request_map};
use super::species::model::{PLANTING_SITES, fetch_all_species, fmt_num};
use super::reports::short_datetime;

const CARD: &str = "bg-white shadow rounded-lg p-6";
const BTN: &str = "inline-flex items-center justify-center gap-1.5 rounded-md px-3 py-2 text-sm font-medium transition-colors disabled:opacity-50 disabled:cursor-not-allowed";
const BTN_PRIMARY: &str = "bg-primary-700 text-white hover:bg-primary-800";
const BTN_SECONDARY: &str = "border border-gray-300 bg-white text-gray-700 hover:bg-gray-50";
const BTN_DANGER: &str = "border border-red-300 bg-white text-red-700 hover:bg-red-50";
const TH: &str = "px-3 py-2 text-left text-xs font-medium text-gray-500 uppercase tracking-wider";
const TD: &str = "px-3 py-2 text-sm text-gray-700 align-top";
const LABEL: &str = "block text-xs font-semibold uppercase tracking-wider text-gray-500 mb-1";
const MAX_PHOTO_BYTES: f64 = 15.0 * 1024.0 * 1024.0;

/// Status filters: (query value, Spanish, English).
const FILTERS: [(&str, &str, &str); 4] = [
    ("open", "Por aprobar", "To approve"),
    ("AP", "Aprobadas", "Approved"),
    ("RJ", "Rechazadas", "Rejected"),
    ("all", "Todas", "All"),
];

fn url(path: &str) -> String {
    format!("{API_BASE}/api/v1/fieldwork/review/{path}")
}

fn id_of(v: &Value) -> i64 {
    v["id"].as_i64().unwrap_or_default()
}

/// Phones and tablets: the tray is read-only there (approving is done from a computer).
/// The server refuses it too, by the same User-Agent markers.
fn is_phone() -> bool {
    let Some(w) = web_sys::window() else { return false };
    let agent = w.navigator().user_agent().unwrap_or_default().to_lowercase();
    let by_agent = ["mobi", "android", "iphone", "ipad", "ipod", "windows phone"].iter().any(|m| agent.contains(m));
    let touch_only = w
        .match_media("(hover: none) and (pointer: coarse)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches());
    by_agent || touch_only
}

fn is_open(v: &Value) -> bool {
    matches!(v["status"].as_str(), Some("PE" | "FA"))
}

fn point(v: &Value, lat: &str, lon: &str) -> Option<(f64, f64)> {
    Some((v[lat].as_f64()?, v[lon].as_f64()?))
}

/// Metres the tree moves (relocations).
fn moved_m(v: &Value) -> Option<f64> {
    if !matches!(v["kind"].as_str(), Some("RL" | "ED")) {
        return None;
    }
    Some(distance_m(point(v, "tree_lat", "tree_lon")?, point(v, "lat", "lon")?))
}

fn kind_label(i: I18n, v: &Value) -> &'static str {
    match v["kind"].as_str() {
        Some("RL") => i.t("Reubicar", "Move"),
        Some("NW") => i.t("Árbol nuevo", "New tree"),
        Some("ED") if v["removal_reason"].as_str().is_some_and(|r| !r.is_empty()) => i.t("Ya no existe", "No longer exists"),
        Some("ED") => i.t("Edición", "Edit"),
        _ => i.t("Foto", "Photo"),
    }
}

fn status_badge(i: I18n, v: &Value) -> (&'static str, &'static str) {
    match v["status"].as_str() {
        Some("AP") => (i.t("Aprobada", "Approved"), "bg-green-100 text-green-800"),
        Some("RJ") => (i.t("Rechazada", "Rejected"), "bg-gray-200 text-gray-700"),
        Some("FA") => (i.t("Falló, reintentar", "Failed, retry"), "bg-red-100 text-red-800"),
        _ => (i.t("Por aprobar", "To approve"), "bg-amber-100 text-amber-800"),
    }
}

/// Every page of the list (the server pages by 20).
async fn fetch_all(auth: Auth, status: &str) -> Result<Vec<Value>, String> {
    let mut rows = Vec::new();
    let mut next = Some(url(&format!("?status={status}")));
    while let Some(u) = next {
        let v = auth.get_json(&u).await?;
        rows.extend(v["results"].as_array().cloned().unwrap_or_default());
        next = v["next"].as_str().map(str::to_string);
    }
    Ok(rows)
}

/// POST without body; returns (status, JSON).
async fn post(auth: Auth, path: &str) -> Result<(u16, Value), String> {
    auth.post_json(&url(path), None).await
}

#[component]
pub fn FieldReview() -> impl IntoView {
    let auth = Auth::use_ctx();
    let i = I18n::use_ctx();
    let filter = RwSignal::new("open");
    let phone = is_phone();
    let rows = RwSignal::new(Vec::<Value>::new());
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);
    let notice = RwSignal::new(None::<String>);
    let selected = RwSignal::new(None::<i64>);
    let checked = RwSignal::new(HashSet::<i64>::new());
    let busy = RwSignal::new(false);
    // Bumped after each change so the open detail reloads its photo and map.
    let version = RwSignal::new(0u32);

    let load = move || {
        loading.set(true);
        let status = filter.get_untracked();
        spawn_local(async move {
            match fetch_all(auth, status).await {
                Ok(list) => {
                    let keep = selected.get_untracked().filter(|id| list.iter().any(|r| id_of(r) == *id));
                    selected.try_set(keep.or_else(|| list.first().map(id_of)));
                    checked.try_update(|c| c.retain(|id| list.iter().any(|r| id_of(r) == *id)));
                    rows.try_set(list);
                    error.try_set(None);
                }
                Err(e) if e == "401" => {}
                Err(e) => {
                    error.try_set(Some(format!("{}: {e}", i.t("No se pudo cargar la bandeja", "Could not load the tray"))));
                }
            }
            loading.try_set(false);
            version.try_update(|v| *v += 1);
        });
    };
    Effect::new(move |_| {
        filter.track();
        load();
    });

    let on_done = Callback::new(move |msg: String| {
        notice.set(Some(msg));
        load();
    });

    // Approve or reject the checked proposals, one by one; failures are listed.
    let batch = move |approve: bool| {
        let ids: Vec<i64> = rows.with_untracked(|r| r.iter().map(id_of).filter(|id| checked.with_untracked(|c| c.contains(id))).collect());
        if ids.is_empty() || busy.get_untracked() {
            return;
        }
        if !approve {
            let ask = i.t("¿Rechazar las propuestas marcadas? El censo no cambia.", "Reject the checked proposals? The census does not change.");
            if !web_sys::window().and_then(|w| w.confirm_with_message(ask).ok()).unwrap_or(false) {
                return;
            }
        }
        busy.set(true);
        spawn_local(async move {
            let (mut ok, mut failed) = (0, Vec::new());
            for id in ids {
                let path = format!("{id}/{}/", if approve { "approve" } else { "reject" });
                match post(auth, &path).await {
                    Ok((200, _)) => ok += 1,
                    Ok((_, v)) => failed.push(format!("#{id}: {}", v["detail"].as_str().unwrap_or("error"))),
                    Err(e) => failed.push(format!("#{id}: {e}")),
                }
            }
            busy.try_set(false);
            checked.try_update(HashSet::clear);
            let mut msg = if approve {
                format!("{ok} {}", i.t("aplicadas al censo.", "applied to the census."))
            } else {
                format!("{ok} {}", i.t("rechazadas.", "rejected."))
            };
            if !failed.is_empty() {
                msg.push_str(&format!(" {} {}", i.t("No se aplicaron:", "Not applied:"), failed.join("; ")));
            }
            on_done.run(msg);
        });
    };

    let all_checked = move || {
        rows.with(|r| {
            let open: Vec<i64> = r.iter().filter(|v| is_open(v)).map(id_of).collect();
            !open.is_empty() && checked.with(|c| open.iter().all(|id| c.contains(id)))
        })
    };
    let toggle_all = move |_| {
        let on = !all_checked();
        let open: Vec<i64> = rows.with_untracked(|r| r.iter().filter(|v| is_open(v)).map(id_of).collect());
        checked.update(|c| if on { c.extend(open) } else { c.clear() });
    };
    let n_checked = move || checked.with(HashSet::len);

    view! {
        <div class=format!("{CARD} mb-6")>
            <div class="flex flex-wrap items-start justify-between gap-3">
                <div>
                    <h2 class="text-lg font-bold text-primary-700">{move || i.t("Cambios de campo por aprobar", "Field changes to approve")}</h2>
                    <p class="mt-1 text-sm text-gray-600">
                        {move || i.t(
                            "Lo enviado desde el mapa (ediciones de registros, árboles nuevos). Antes de aprobar puede corregir cada valor, la foto, el punto o la nota. Nada cambia en el censo hasta que apruebe.",
                            "What was sent from the map (record edits, new trees). Before approving you can correct each value, the photo, the point or the note. Nothing changes in the census until you approve.",
                        )}
                    </p>
                </div>
                <div class="flex rounded-md border border-gray-300 text-sm overflow-hidden">
                    {FILTERS.iter().map(|&(value, es, en)| view! {
                        <button type="button"
                            class=move || format!("px-3 py-1.5 {}", if filter.get() == value { "bg-primary-700 text-white" } else { "bg-white text-gray-700 hover:bg-gray-50" })
                            on:click=move |_| { notice.set(None); filter.set(value); }>
                            {move || i.t(es, en)}
                        </button>
                    }).collect_view()}
                </div>
            </div>

            {move || notice.get().map(|m| view! {
                <p class="mt-4 rounded-md bg-green-50 px-3 py-2 text-sm text-green-800">{m}</p>
            })}
            {move || error.get().map(|m| view! {
                <p class="mt-4 rounded-md bg-red-50 px-3 py-2 text-sm text-red-700">{m}</p>
            })}

            {phone.then(|| view! {
                <p class="mt-4 rounded-md bg-amber-50 px-3 py-2 text-sm text-amber-800">
                    {move || i.t(
                        "Desde el celular solo puede consultar. Aprobar, rechazar o editar se hace desde el computador.",
                        "On a phone you can only look. Approving, rejecting or editing is done from a computer.",
                    )}
                </p>
            })}

            <Show when=move || !phone && filter.get() == "open" && rows.with(|r| !r.is_empty())>
                <div class="mt-4 flex flex-wrap items-center gap-2">
                    <button type="button" class=format!("{BTN} {BTN_PRIMARY}")
                        disabled=move || n_checked() == 0 || busy.get()
                        on:click=move |_| batch(true)>
                        {move || format!("{} ({})", i.t("Aprobar marcadas", "Approve checked"), n_checked())}
                    </button>
                    <button type="button" class=format!("{BTN} {BTN_DANGER}")
                        disabled=move || n_checked() == 0 || busy.get()
                        on:click=move |_| batch(false)>
                        {move || i.t("Rechazar marcadas", "Reject checked")}
                    </button>
                    <Show when=move || busy.get()>
                        <span class="text-sm text-gray-500">{move || i.t("Procesando…", "Working…")}</span>
                    </Show>
                </div>
            </Show>

            {move || {
                if loading.get() && rows.with(Vec::is_empty) {
                    return view! { <p class="mt-4 text-sm text-gray-500">{i.t("Cargando…", "Loading…")}</p> }.into_any();
                }
                if rows.with(Vec::is_empty) {
                    let msg = if filter.get() == "open" { i.t("No hay cambios por aprobar.", "No changes to approve.") } else { i.t("No hay propuestas.", "No proposals.") };
                    return view! { <p class="mt-4 text-sm text-gray-500">{msg}</p> }.into_any();
                }
                view! {
                    <div class="mt-4 grid gap-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
                        <div class="overflow-x-auto">
                            <table class="min-w-full divide-y divide-gray-200">
                                <thead class="bg-gray-50">
                                    <tr>
                                        <th class=TH>
                                            <input type="checkbox" class="h-4 w-4" prop:checked=all_checked on:change=toggle_all disabled=phone
                                                aria-label=move || i.t("Marcar todas", "Check all") />
                                        </th>
                                        <th class=TH>"#"</th>
                                        <th class=TH>{move || i.t("Tipo", "Kind")}</th>
                                        <th class=TH>{move || i.t("Árbol", "Tree")}</th>
                                        <th class=TH>{move || i.t("Enviado", "Sent")}</th>
                                        <th class=TH>{move || i.t("Estado", "Status")}</th>
                                    </tr>
                                </thead>
                                <tbody class="divide-y divide-gray-100">
                                    {move || rows.get().into_iter().map(|r| {
                                        let id = id_of(&r);
                                        let open = is_open(&r) && !phone;
                                        let tree = match r["record"].as_i64() {
                                            Some(t) => format!("#{t} {}", r["tree_name"].as_str().unwrap_or_default()),
                                            None => r["species_name"].as_str().unwrap_or_default().to_string(),
                                        };
                                        let extra = match (moved_m(&r), r["photo"].is_string()) {
                                            (Some(m), photo) => format!("{m:.1} m{}", if photo { " · foto" } else { "" }),
                                            (None, true) => "foto".to_string(),
                                            (None, false) => String::new(),
                                        };
                                        let (badge, badge_class) = status_badge(i, &r);
                                        let kind = kind_label(i, &r);
                                        let who = r["submitted_by"].as_str().unwrap_or_default().to_string();
                                        let when = short_datetime(r["created_at"].as_str().unwrap_or_default());
                                        view! {
                                            <tr class=move || format!("cursor-pointer {}", if selected.get() == Some(id) { "bg-primary-50" } else { "hover:bg-gray-50" })
                                                on:click=move |_| selected.set(Some(id))>
                                                <td class=TD on:click=|ev| ev.stop_propagation()>
                                                    <Show when=move || open>
                                                        <input type="checkbox" class="h-4 w-4"
                                                            prop:checked=move || checked.with(|c| c.contains(&id))
                                                            on:change=move |_| checked.update(|c| if !c.remove(&id) { c.insert(id); }) />
                                                    </Show>
                                                </td>
                                                <td class=TD>{id}</td>
                                                <td class=TD>
                                                    <div>{kind}</div>
                                                    <div class="text-xs text-gray-500">{extra}</div>
                                                </td>
                                                <td class=TD>{tree}</td>
                                                <td class=TD>
                                                    <div>{who}</div>
                                                    <div class="text-xs text-gray-500">{when}</div>
                                                </td>
                                                <td class=TD>
                                                    <span class=format!("rounded-full px-2 py-0.5 text-xs font-medium {badge_class}")>{badge}</span>
                                                </td>
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                        <div>
                            {move || {
                                version.track();
                                let id = selected.get()?;
                                let row = rows.with_untracked(|r| r.iter().find(|v| id_of(v) == id).cloned())?;
                                Some(view! { <ReviewDetail row=row on_done=on_done /> })
                            }}
                        </div>
                    </div>
                }.into_any()
            }}
        </div>
    }
}

/// One proposal: where it moves (small map, the new point can be dragged), the photo,
/// the note, and the buttons.
#[component]
fn ReviewDetail(row: Value, on_done: Callback<String>) -> impl IntoView {
    let auth = Auth::use_ctx();
    let i = I18n::use_ctx();
    let id = id_of(&row);
    let open = is_open(&row) && !is_phone();
    let kind = row["kind"].as_str().unwrap_or_default().to_string();
    let proposed = point(&row, "lat", "lon");
    let current = point(&row, "tree_lat", "tree_lon");
    let can_move = open && kind != "PH";

    let moved_to = RwSignal::new(None::<(f64, f64)>);
    let note = RwSignal::new(row["note"].as_str().unwrap_or_default().to_string());
    let original_note = StoredValue::new(note.get_untracked());
    let had_photo = row_has_photo(&row);
    let new_photo = StoredValue::new_local(None::<web_sys::File>);
    let new_preview = RwSignal::new(None::<String>);
    let photo_url = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    // Proposed values (edits and new trees), editable while open.
    let has_values = matches!(kind.as_str(), "ED" | "NW");
    let values = Proposed::new(&row);
    let original_values = StoredValue::new(values.snapshot());
    let values_dirty = move || has_values && original_values.with_value(|o| *o != values.snapshot_tracked());

    let dirty = move || values_dirty() || moved_to.get().is_some() || new_preview.get().is_some() || original_note.with_value(|o| note.with(|n| n != o));
    let distance = move || {
        let to = moved_to.get().or(proposed)?;
        current.map(|c| distance_m(c, to))
    };

    // The stored photo is not a public file: fetched with the session, shown as a blob.
    if row["photo"].is_string() {
        spawn_local(async move {
            let resp = auth.send(|b| b.build().map_err(|e| e.to_string()), &url(&format!("{id}/photo/")), "GET").await;
            let Ok(resp) = resp else { return };
            if !resp.ok() {
                return;
            }
            let Ok(bytes) = resp.binary().await else { return };
            let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes.as_slice()));
            if let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence(&parts) {
                if let Ok(u) = web_sys::Url::create_object_url_with_blob(&blob) {
                    if photo_url.try_set(Some(u.clone())).is_some() {
                        let _ = web_sys::Url::revoke_object_url(&u); // already gone
                    }
                }
            }
        });
    }
    on_cleanup(move || {
        for u in [photo_url.try_get_untracked().flatten(), new_preview.try_get_untracked().flatten()].into_iter().flatten() {
            let _ = web_sys::Url::revoke_object_url(&u);
        }
    });

    let on_photo = move |ev: leptos::ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        let Some(f) = input.files().and_then(|l| l.get(0)) else { return };
        if f.size() > MAX_PHOTO_BYTES {
            error.set(Some(i.t("La foto pesa más de 15 MB.", "The photo is larger than 15 MB.").into()));
            return;
        }
        if let Some(old) = new_preview.get_untracked() {
            let _ = web_sys::Url::revoke_object_url(&old);
        }
        new_preview.set(web_sys::Url::create_object_url_with_blob(&f).ok());
        new_photo.set_value(Some(f));
        error.set(None);
    };

    // Save the edits (if any), then approve or reject.
    let act = move |then: Option<&'static str>| {
        if busy.get_untracked() {
            return;
        }
        if then == Some("reject") {
            let ask = i.t("¿Rechazar esta propuesta? El censo no cambia.", "Reject this proposal? The census does not change.");
            if !web_sys::window().and_then(|w| w.confirm_with_message(ask).ok()).unwrap_or(false) {
                return;
            }
        }
        let save = dirty() && then != Some("reject");
        let value_fields = if values_dirty() { values.fields() } else { Vec::new() };
        if value_fields.iter().any(|(k, v)| k.ends_with('m') && !v.is_empty() && v.replace(',', ".").parse::<f64>().is_err()) {
            error.set(Some(i.t("Las mediciones deben ser números.", "Measurements must be numbers.").into()));
            return;
        }
        let to = moved_to.get_untracked();
        let note_v = note.get_untracked();
        let photo = new_photo.get_value();
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            if save {
                let resp = auth
                    .send(
                        |b| {
                            let form = web_sys::FormData::new().map_err(|_| "FormData".to_string())?;
                            form.append_with_str("note", &note_v).map_err(|_| "FormData".to_string())?;
                            for (k, v) in &value_fields {
                                form.append_with_str(k, &v.replace(',', ".")).map_err(|_| "FormData".to_string())?;
                            }
                            if let Some((lat, lon)) = to {
                                form.append_with_str("latitude", &format!("{lat:.7}")).map_err(|_| "FormData".to_string())?;
                                form.append_with_str("longitude", &format!("{lon:.7}")).map_err(|_| "FormData".to_string())?;
                            }
                            if let Some(f) = &photo {
                                form.append_with_blob_and_filename("photo", f, &f.name()).map_err(|_| "FormData".to_string())?;
                            }
                            b.body(form).map_err(|e| e.to_string())
                        },
                        &url(&format!("{id}/edit/")),
                        "POST",
                    )
                    .await;
                match resp {
                    Ok(r) if r.ok() => {}
                    Ok(r) => {
                        let status = r.status();
                        let v = r.json::<Value>().await.unwrap_or(Value::Null);
                        error.try_set(Some(field_errors(&v, status)));
                        busy.try_set(false);
                        return;
                    }
                    Err(e) => {
                        if e != "401" {
                            error.try_set(Some(i.t("No se pudo guardar. Revise la conexión.", "Could not save. Check the connection.").into()));
                        }
                        busy.try_set(false);
                        return;
                    }
                }
            }
            let msg = match then {
                None => format!("#{id}: {}", i.t("cambios guardados.", "changes saved.")),
                Some(action) => match post(auth, &format!("{id}/{action}/")).await {
                    Ok((200, _)) if action == "approve" => format!("#{id}: {}", i.t("aplicada al censo.", "applied to the census.")),
                    Ok((200, _)) => format!("#{id}: {}", i.t("rechazada.", "rejected.")),
                    Ok((_, v)) => {
                        let detail = v["detail"].as_str().unwrap_or("error").to_string();
                        format!("#{id}: {} {detail}", i.t("no se aplicó; queda para reintentar:", "not applied; kept to retry:"))
                    }
                    Err(e) => format!("#{id}: {e}"),
                },
            };
            busy.try_set(false);
            on_done.run(msg);
        });
    };

    let (badge, badge_class) = status_badge(i, &row);
    let title = match row["record"].as_i64() {
        Some(t) => format!("{} · #{t} {}", kind_label(i, &row), row["tree_name"].as_str().unwrap_or_default()),
        None => kind_label(i, &row).to_string(),
    };
    let species = row["species_name"].as_str().unwrap_or_default().to_string();
    let sent = format!(
        "{} · {}",
        row["submitted_by"].as_str().unwrap_or_default(),
        short_datetime(row["created_at"].as_str().unwrap_or_default())
    );
    let conflict = row["hood_conflict"].as_str().map(|p| {
        format!(
            "{} {}; {} {p}",
            i.t("Barrio reportado:", "Reported barrio:"),
            row["reported_neighborhood"].as_str().unwrap_or_default(),
            i.t("el punto está en", "the point is in")
        )
    });
    let failure = (row["status"].as_str() == Some("FA")).then(|| row["error"].as_str().unwrap_or_default().to_string());
    let has_map = proposed.is_some() || current.is_some();

    view! {
        <div class="rounded-lg border border-gray-200 p-4">
            <div class="flex items-start justify-between gap-2">
                <div>
                    <h3 class="font-semibold text-gray-900">{format!("#{id} · {title}")}</h3>
                    <p class="text-sm italic text-gray-600">{species}</p>
                    <p class="text-xs text-gray-500">{sent}</p>
                </div>
                <span class=format!("shrink-0 rounded-full px-2 py-0.5 text-xs font-medium {badge_class}")>{badge}</span>
            </div>

            {failure.map(|e| view! { <p class="mt-3 rounded-md bg-red-50 px-3 py-2 text-sm text-red-700">{e}</p> })}
            {conflict.map(|c| view! { <p class="mt-3 rounded-md bg-amber-50 px-3 py-2 text-sm text-amber-800">{c}</p> })}

            {has_values.then(|| view! { <ValuesTable row=row.clone() values=values open=open /> })}

            {has_map.then(|| view! {
                <div class="mt-3">
                    <MiniMap current=current proposed=proposed draggable=can_move moved_to=moved_to />
                    <p class="mt-1 text-xs text-gray-500">
                        {move || distance().map(|d| format!("{}: {d:.1} m. ", i.t("Desplazamiento", "Displacement"))).unwrap_or_default()}
                        {move || if can_move {
                            i.t("Gris: donde está hoy. Rojo: el punto propuesto; arrástrelo para corregirlo.", "Gray: where it is now. Red: the proposed point; drag it to fix it.")
                        } else {
                            i.t("Gris: donde estaba. Rojo: el punto propuesto.", "Gray: where it was. Red: the proposed point.")
                        }}
                    </p>
                    <Show when=move || moved_to.get().is_some()>
                        <button type="button" class="mt-1 text-xs text-primary-700 underline"
                            on:click=move |_| moved_to.set(None)>
                            {move || i.t("Deshacer el ajuste del punto", "Undo the point change")}
                        </button>
                    </Show>
                    // The main map, centered here: the zone with the team's other pending
                    // changes (yellow) around it.
                    {proposed.or(current).map(|(lat, lon)| {
                        let navigate = leptos_router::hooks::use_navigate();
                        view! {
                            <button type="button" class="mt-1 ml-3 text-xs text-primary-700 underline"
                                on:click=move |_| {
                                    request_map(MapRequest { id, lat, lon, change: false });
                                    navigate("/map", Default::default());
                                }>
                                {move || i.t("Ver la zona en el mapa principal", "See the area on the main map")}
                            </button>
                        }
                    })}
                </div>
            })}

            <div class="mt-4">
                <span class=LABEL>{move || i.t("Foto", "Photo")}</span>
                {move || match new_preview.get().or(photo_url.get()) {
                    Some(src) => view! { <a href=src.clone() target="_blank"><img src=src.clone() class="max-h-64 rounded-md border border-gray-200" alt="" /></a> }.into_any(),
                    None if had_photo => view! { <p class="text-sm text-gray-500">{i.t("Cargando foto…", "Loading photo…")}</p> }.into_any(),
                    None => view! { <p class="text-sm text-gray-500">{i.t("Sin foto.", "No photo.")}</p> }.into_any(),
                }}
                <Show when=move || open>
                    <label class=format!("{BTN} {BTN_SECONDARY} mt-2 cursor-pointer")>
                        {move || if new_preview.get().is_some() || had_photo { i.t("Cambiar foto", "Change photo") } else { i.t("Agregar foto", "Add photo") }}
                        <input type="file" accept="image/*" class="sr-only" on:change=on_photo />
                    </label>
                </Show>
            </div>

            <div class="mt-4">
                <span class=LABEL>{move || i.t("Nota / comentario", "Note / comment")}</span>
                <textarea rows="2" class="w-full rounded-md border border-gray-300 px-3 py-2 text-sm disabled:bg-gray-50"
                    prop:value=move || note.get() disabled=!open
                    on:input=move |ev| note.set(event_target_value(&ev)) />
            </div>

            {move || error.get().map(|e| view! { <p class="mt-3 rounded-md bg-red-50 px-3 py-2 text-sm text-red-700">{e}</p> })}

            <Show when=move || open>
                <div class="mt-4 flex flex-wrap gap-2">
                    <button type="button" class=format!("{BTN} {BTN_PRIMARY}") disabled=move || busy.get()
                        on:click=move |_| act(Some("approve"))>
                        {move || if dirty() { i.t("Guardar y aprobar", "Save and approve") } else { i.t("Aprobar", "Approve") }}
                    </button>
                    <button type="button" class=format!("{BTN} {BTN_SECONDARY}") disabled=move || busy.get() || !dirty()
                        on:click=move |_| act(None)>
                        {move || i.t("Guardar sin aprobar", "Save without approving")}
                    </button>
                    <button type="button" class=format!("{BTN} {BTN_DANGER}") disabled=move || busy.get()
                        on:click=move |_| act(Some("reject"))>
                        {move || i.t("Rechazar", "Reject")}
                    </button>
                </div>
            </Show>
        </div>
    }
}

/// The values a proposal sets (as text; empty: unchanged), editable in the tray.
#[derive(Clone, Copy)]
struct Proposed {
    species_id: RwSignal<Option<i64>>,
    species_text: RwSignal<String>,
    common_name: RwSignal<String>,
    planting_site: RwSignal<String>,
    measures: [RwSignal<String>; 4],
    removal_reason: RwSignal<String>,
}

type Snapshot = (Option<i64>, String, String, [String; 4], String);

impl Proposed {
    fn new(row: &Value) -> Self {
        let text = |k: &str| row[k].as_str().unwrap_or_default().to_string();
        let species_id = row["species"].as_i64();
        Proposed {
            species_id: RwSignal::new(species_id),
            species_text: RwSignal::new(if species_id.is_some() { text("species_name") } else { String::new() }),
            common_name: RwSignal::new(text("common_name")),
            planting_site: RwSignal::new(text("planting_site")),
            measures: std::array::from_fn(|k| RwSignal::new(row[MEASURES[k].0].as_f64().map(fmt_num).unwrap_or_default())),
            removal_reason: RwSignal::new(text("removal_reason")),
        }
    }
    fn snapshot(&self) -> Snapshot {
        (
            self.species_id.get_untracked(),
            self.common_name.get_untracked(),
            self.planting_site.get_untracked(),
            std::array::from_fn(|k| self.measures[k].get_untracked()),
            self.removal_reason.get_untracked(),
        )
    }
    fn snapshot_tracked(&self) -> Snapshot {
        (
            self.species_id.get(),
            self.common_name.get(),
            self.planting_site.get(),
            std::array::from_fn(|k| self.measures[k].get()),
            self.removal_reason.get(),
        )
    }
    /// Every value, for `edit/` (an empty measurement clears it).
    fn fields(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("common_name", self.common_name.get_untracked().trim().to_string()),
            ("planting_site", self.planting_site.get_untracked()),
            ("removal_reason", self.removal_reason.get_untracked()),
        ];
        if let Some(id) = self.species_id.get_untracked() {
            out.push(("species", id.to_string()));
        }
        for (k, (field, ..)) in MEASURES.iter().enumerate() {
            out.push((*field, self.measures[k].get_untracked().trim().to_string()));
        }
        out
    }
}

/// Each value of an edit or a new tree: what the census says (before the approval: today;
/// after it: what it was) next to what is proposed, editable while the proposal is open.
#[component]
fn ValuesTable(row: Value, values: Proposed, open: bool) -> impl IntoView {
    let i = I18n::use_ctx();
    let is_edit = row["kind"].as_str() == Some("ED");
    let applied = row["status"].as_str() == Some("AP");
    let current = row["current"].clone();
    let previous = row["previous_values"].clone();
    // The census value: after approval, the one replaced (if it changed).
    let before = |cur_key: &str, prev_key: &str| -> String {
        let v = if applied && !previous[prev_key].is_null() { &previous[prev_key] } else { &current[cur_key] };
        match v {
            Value::String(s) if !s.is_empty() => s.replace('_', " "),
            Value::Number(n) => n.as_f64().map(fmt_num).unwrap_or_default(),
            _ => "—".to_string(),
        }
    };
    let species = LocalResource::new(move || async move {
        if !open {
            return Vec::new();
        }
        fetch_all_species()
            .await
            .map(|all| all.iter().map(|s| Choice::new(s.id, s.scientific_name.clone())).collect())
            .unwrap_or_default()
    });
    let site_label = move |code: &str| {
        PLANTING_SITES.iter().find(|(c, ..)| *c == code).map(|(_, es, en)| i.t(es, en).to_string()).unwrap_or_else(|| "—".into())
    };
    let input = "w-full rounded-md border border-gray-300 px-2 py-1 text-sm disabled:border-transparent disabled:bg-transparent disabled:px-0";
    let cell_cls = move |changed: bool| if changed { "px-3 py-2 align-top bg-amber-50" } else { "px-3 py-2 align-top" };
    let text_box = move |s: RwSignal<String>| view! {
        <input type="text" class=input disabled=!open placeholder="—" prop:value=move || s.get() on:input=move |ev| s.set(event_target_value(&ev)) />
    };
    let line = move |label: String, was: String, changed: Signal<bool>, editor: AnyView| view! {
        <tr class="border-b border-gray-100">
            <th scope="row" class="px-3 py-2 text-left align-top text-sm font-semibold text-gray-900">{label}</th>
            <td class="px-3 py-2 align-top text-sm text-gray-500">{was}</td>
            <td class=move || cell_cls(changed.get())>{editor}</td>
        </tr>
    };
    let species_before = before("species_name", "species");
    let species_changed = {
        let b = species_before.clone();
        Signal::derive(move || values.species_id.get().is_some() && values.species_text.with(|t| *t != b))
    };
    let site_before_code = current["planting_site"].as_str().unwrap_or_default().to_string();
    let site_before = if applied && previous["planting_site"].is_string() {
        site_label(previous["planting_site"].as_str().unwrap_or_default())
    } else {
        site_label(&site_before_code)
    };
    let name_before = before("common_name", "common_name");
    view! {
        <div class="mt-3 overflow-hidden rounded-md border border-gray-200">
            <table class="min-w-full">
                <thead class="bg-gray-50">
                    <tr>
                        <th class=TH>{move || i.t("Dato", "Value")}</th>
                        <th class=TH>{move || if applied { i.t("Antes", "Before") } else { i.t("Actual", "Now") }}</th>
                        <th class=TH>{move || i.t("Propuesto", "Proposed")}</th>
                    </tr>
                </thead>
                <tbody>
                    {line(i.t("Especie", "Species").into(), species_before, species_changed, view! {
                        <div class="italic">
                            {if open {
                                view! {
                                    <Autocomplete
                                        choices=Signal::derive(move || species.get().unwrap_or_default())
                                        text=values.species_text
                                        selected=values.species_id
                                        placeholder=("Sin cambio", "No change")
                                    />
                                }.into_any()
                            } else {
                                (move || { let t = values.species_text.get(); if t.is_empty() { "—".to_string() } else { t } }).into_any()
                            }}
                        </div>
                    }.into_any())}
                    {line(i.t("Nombre común", "Common name").into(), name_before.clone(),
                        Signal::derive(move || values.common_name.with(|n| !n.trim().is_empty() && *n != name_before)),
                        text_box(values.common_name).into_any())}
                    {line(i.t("Emplazamiento", "Planting site").into(), site_before,
                        Signal::derive(move || values.planting_site.with(|p| !p.is_empty() && *p != site_before_code)),
                        view! {
                            <select class=input disabled=!open on:change=move |ev| values.planting_site.set(event_target_value(&ev))>
                                <option value="" selected=move || values.planting_site.with(String::is_empty)>{move || i.t("Sin cambio", "No change")}</option>
                                {PLANTING_SITES.iter().map(|&(code, es, en)| view! {
                                    <option value=code selected=move || values.planting_site.get() == code>{move || i.t(es, en)}</option>
                                }).collect_view()}
                            </select>
                        }.into_any())}
                    {MEASURES.iter().enumerate().map(|(k, &(key, es, en, unit))| {
                        let was = before(key, key);
                        let was_num = current[key].as_f64();
                        let s = values.measures[k];
                        line(format!("{} ({unit})", i.t(es, en)), was,
                            Signal::derive(move || {
                                let t = s.get().replace(',', ".");
                                t.trim().parse::<f64>().ok().is_some_and(|x| was_num.is_none_or(|w| (w - x).abs() > 1e-6))
                            }),
                            text_box(s).into_any())
                    }).collect_view()}
                    {is_edit.then(|| line(i.t("Estado", "State").into(),
                        if applied && previous["status"].is_string() || current["status"].as_str() == Some("AC") { i.t("En pie", "Standing").into() } else { i.t("Retirado", "Removed").into() },
                        Signal::derive(move || !values.removal_reason.with(String::is_empty)),
                        view! {
                            <select class=input disabled=!open on:change=move |ev| values.removal_reason.set(event_target_value(&ev))>
                                <option value="" selected=move || values.removal_reason.with(String::is_empty)>{move || i.t("Sigue en pie", "Still standing")}</option>
                                {REMOVAL_REASONS.iter().map(|&(code, es, en)| view! {
                                    <option value=code selected=move || values.removal_reason.get() == code>{move || format!("{}: {}", i.t("Ya no existe", "Gone"), i.t(es, en))}</option>
                                }).collect_view()}
                            </select>
                        }.into_any()))}
                </tbody>
            </table>
        </div>
    }
}

fn row_has_photo(row: &Value) -> bool {
    row["photo"].is_string()
}

const PIN_HTML: &str = r#"<div style="width:18px;height:18px;border-radius:50%;background:#B91C1C;border:3px solid white;box-shadow:0 0 0 1px #7f1d1d,0 1px 4px rgba(0,0,0,.4);cursor:grab"></div>"#;

/// The tree's current point (gray) and the proposed one (red, draggable when editable),
/// joined by a dashed line.
#[component]
fn MiniMap(
    current: Option<(f64, f64)>,
    proposed: Option<(f64, f64)>,
    draggable: bool,
    moved_to: RwSignal<Option<(f64, f64)>>,
) -> impl IntoView {
    let node = NodeRef::<leptos::html::Div>::new();
    let map_cell = StoredValue::new_local(None::<LMap>);
    let pin_cell = StoredValue::new_local(None::<(Layer, Option<Layer>)>);

    Effect::new(move |_| {
        let Some(el) = node.get() else { return };
        let el: web_sys::HtmlElement = el.into();
        let container = el.clone();
        when_connected(el, move || {
            let Ok(map) = L::map_with(&container, &to_js(&json!({ "scrollWheelZoom": false }))) else { return };
            L::tile_layer(
                "https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png",
                &to_js(&json!({ "maxZoom": 23, "maxNativeZoom": 19, "attribution": "© OpenStreetMap" })),
            )
            .add_to(&map);
            let ll = |(lat, lon): (f64, f64)| L::lat_lng(lat, lon);
            if let Some(c) = current {
                L::circle_marker(&ll(c), &to_js(&json!({ "radius": 7, "color": "#374151", "weight": 2, "fillColor": "#9CA3AF", "fillOpacity": 0.9 })))
                    .add_to(&map);
            }
            if let Some(p) = proposed {
                let line = current.map(|c| {
                    L::polyline(&to_js(&json!([[c.0, c.1], [p.0, p.1]])), &to_js(&json!({ "color": "#B91C1C", "weight": 2, "dashArray": "5 5" })))
                        .add_to(&map)
                });
                let icon = L::div_icon(&to_js(&json!({ "html": PIN_HTML, "className": "", "iconSize": [18, 18], "iconAnchor": [9, 9] })));
                let opts = js_sys::Object::new();
                let _ = js_sys::Reflect::set(&opts, &"icon".into(), &icon);
                let _ = js_sys::Reflect::set(&opts, &"draggable".into(), &draggable.into());
                let pin = L::marker(&ll(p), &opts).add_to(&map);
                if draggable {
                    let (pin2, line2) = (pin.clone(), line.clone());
                    let on_drag = Closure::<dyn FnMut(JsValue)>::new(move |_| {
                        let at = pin2.get_lat_lng();
                        let num = |k: &str| js_sys::Reflect::get(&at, &k.into()).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let to = (num("lat"), num("lng"));
                        if let (Some(l), Some(c)) = (&line2, current) {
                            l.set_lat_lngs(&to_js(&json!([[c.0, c.1], [to.0, to.1]])));
                        }
                        moved_to.try_set(Some(to));
                    });
                    pin.on("drag", on_drag.as_ref().unchecked_ref());
                    on_drag.forget();
                }
                pin_cell.set_value(Some((pin, line)));
            }
            let pts: Vec<[f64; 2]> = [current, proposed].into_iter().flatten().map(|(a, b)| [a, b]).collect();
            if pts.len() == 2 {
                map.fit_bounds(&L::lat_lng_bounds(&to_js(&json!(pts))), &to_js(&json!({ "padding": [40, 40], "maxZoom": 21 })));
            } else if let Some(p) = pts.first() {
                map.set_view(&to_js(&json!(p)), 20.0);
            }
            map_cell.set_value(Some(map));
        });
    });

    // "Undo": the pin goes back to the proposed point.
    Effect::new(move |_| {
        if moved_to.get().is_some() {
            return;
        }
        let (Some(p), Some((pin, line))) = (proposed, pin_cell.get_value()) else { return };
        pin.set_lat_lng(&L::lat_lng(p.0, p.1));
        if let (Some(l), Some(c)) = (line, current) {
            l.set_lat_lngs(&to_js(&json!([[c.0, c.1], [p.0, p.1]])));
        }
    });

    on_cleanup(move || {
        if let Some(map) = map_cell.try_get_value().flatten() {
            map.remove();
        }
    });

    view! { <div node_ref=node class="h-64 w-full rounded-md border border-gray-200 z-0"></div> }
}
