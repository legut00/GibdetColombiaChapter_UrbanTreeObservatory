//! Reports page, for the field team: "My submissions" (`fieldwork/proposals/`, the
//! user's own). While a proposal waits for approval its author may open it on the map in
//! the record editor and change it, or withdraw it; reviewed ones are read-only.
//! Pending ones show yellow on the team's map.

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_navigate;
use serde_json::Value;

use crate::api::API_BASE;
use crate::auth::Auth;
use crate::i18n::I18n;

use super::map_edit::{MEASURES, MapRequest, REMOVAL_REASONS, auth_image_url, request_map};
use super::reports::short_datetime;
use super::species::model::fmt_num;

const CARD: &str = "bg-white shadow rounded-lg p-6";
const BTN: &str = "inline-flex items-center justify-center gap-1.5 rounded-md px-3 py-2 text-sm font-medium transition-colors disabled:opacity-50";

/// The tabs: (statuses shown, es, en).
const TABS: [(&[&str], &str, &str); 3] = [
    (&["PE", "FA"], "En espera", "Waiting"),
    (&["AP"], "Aprobados", "Approved"),
    (&["RJ"], "Rechazados", "Rejected"),
];

fn url(path: &str) -> String {
    format!("{API_BASE}/api/v1/fieldwork/proposals/{path}")
}

async fn fetch_mine(auth: Auth) -> Result<Vec<Value>, String> {
    let mut rows = Vec::new();
    let mut next = Some(url(""));
    while let Some(u) = next {
        let v = auth.get_json(&u).await?;
        rows.extend(v["results"].as_array().cloned().unwrap_or_default());
        next = v["next"].as_str().map(str::to_string);
    }
    Ok(rows)
}

fn kind_label(kind: &str, es: bool) -> &'static str {
    match (kind, es) {
        ("ED", true) => "Edición del registro",
        ("ED", false) => "Record edit",
        ("NW", true) => "Árbol nuevo",
        ("NW", false) => "New tree",
        ("RL", true) => "Reubicación",
        ("RL", false) => "Move",
        (_, true) => "Foto",
        (_, false) => "Photo",
    }
}

/// (es, en, classes) of a status chip.
fn status_chip(status: &str) -> (&'static str, &'static str, &'static str) {
    match status {
        "PE" => ("En espera de aprobación", "Waiting for approval", "bg-amber-100 text-amber-900"),
        "AP" => ("Aprobado", "Approved", "bg-green-100 text-green-900"),
        "RJ" => ("Rechazado", "Rejected", "bg-gray-200 text-gray-700"),
        _ => ("Con error: el revisor lo atiende", "Failed: the reviewer will see to it", "bg-red-100 text-red-900"),
    }
}

/// What the proposal says, in short ("DAP 40 cm", "Ya no existe: Caído"…).
fn summary(p: &Value, es: bool) -> Vec<String> {
    let pick = |a: &str, b: &str| if es { a.to_string() } else { b.to_string() };
    let mut out = Vec::new();
    if (p["kind"].as_str() == Some("NW") || p["species"].is_i64())
        && let Some(name) = p["species_name"].as_str()
    {
        out.push(name.to_string());
    }
    if let Some(c) = p["common_name"].as_str().filter(|c| !c.is_empty()) {
        out.push(format!("{} {c}", pick("Nombre común:", "Common name:")));
    }
    for (field, label_es, label_en, unit) in MEASURES {
        if let Some(x) = p[field].as_f64() {
            out.push(format!("{} {} {unit}", if es { label_es } else { label_en }, fmt_num(x)));
        }
    }
    if let Some(site) = p["planting_site"].as_str().filter(|s| !s.is_empty()) {
        out.push(format!("{} {}", pick("Sitio:", "Site:"), site.replace('_', " ")));
    }
    if let Some(code) = p["removal_reason"].as_str().filter(|s| !s.is_empty()) {
        let reason = REMOVAL_REASONS.iter().find(|r| r.0 == code).map(|r| if es { r.1 } else { r.2 }).unwrap_or(code);
        out.push(format!("{} {reason}", pick("Ya no existe:", "No longer exists:")));
    }
    if p["kind"].as_str() != Some("NW") && p["lat"].is_f64() {
        out.push(pick("Nueva ubicación", "New location"));
    }
    out
}

/// Where to show it on the map: the proposed point, else the tree's.
fn place_of(p: &Value) -> Option<(f64, f64)> {
    p["lat"].as_f64().zip(p["lon"].as_f64()).or_else(|| p["tree_lat"].as_f64().zip(p["tree_lon"].as_f64()))
}

#[component]
pub fn MySubmissions() -> impl IntoView {
    let auth = Auth::use_ctx();
    let i = I18n::use_ctx();
    let rows = RwSignal::new(Vec::<Value>::new());
    let loading = RwSignal::new(true);
    let error = RwSignal::new(None::<String>);
    let tab = RwSignal::new(0usize);
    let reload = move || {
        loading.set(true);
        spawn_local(async move {
            match fetch_mine(auth).await {
                Ok(list) => {
                    rows.try_set(list);
                    error.try_set(None);
                }
                Err(e) if e == "401" => {}
                Err(e) => {
                    error.try_set(Some(format!("{}: {e}", i.t("No se pudieron cargar sus envíos", "Could not load your submissions"))));
                }
            }
            loading.try_set(false);
        });
    };
    reload();
    let count = move |k: usize| rows.with(|r| r.iter().filter(|p| TABS[k].0.contains(&p["status"].as_str().unwrap_or(""))).count());
    let shown = move || {
        let wanted = TABS[tab.get()].0;
        rows.with(|r| r.iter().filter(|p| wanted.contains(&p["status"].as_str().unwrap_or(""))).cloned().collect::<Vec<_>>())
    };
    let on_removed = Callback::new(move |id: i64| rows.update(|r| r.retain(|p| p["id"].as_i64() != Some(id))));

    view! {
        <section class=format!("{CARD} mb-6")>
            <h2 class="text-lg font-semibold text-gray-900">{move || i.t("Mis envíos", "My submissions")}</h2>
            <p class="text-sm text-gray-500 mb-4">
                {move || i.t(
                    "Lo que envió desde el mapa. Mientras espera aprobación lo puede modificar o eliminar; en el mapa se ve amarillo.",
                    "What you sent from the map. While it waits for approval you can change or withdraw it; it shows yellow on the map.",
                )}
            </p>
            <div class="flex gap-1 border-b border-gray-200 mb-4" role="tablist">
                {(0..TABS.len())
                    .map(|k| {
                        view! {
                            <button
                                type="button"
                                role="tab"
                                aria-selected=move || (tab.get() == k).to_string()
                                class=move || {
                                    if tab.get() == k {
                                        "-mb-px border-b-2 border-primary-700 px-3 py-2 text-sm font-semibold text-primary-800"
                                    } else {
                                        "-mb-px border-b-2 border-transparent px-3 py-2 text-sm text-gray-600 hover:text-gray-900"
                                    }
                                }
                                on:click=move |_| tab.set(k)
                            >
                                {move || format!("{} ({})", i.t(TABS[k].1, TABS[k].2), count(k))}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            {move || error.get().map(|e| view! { <p class="text-sm text-red-700 mb-3">{e}</p> })}
            {move || {
                let list = shown();
                if loading.get() && list.is_empty() {
                    return view! { <p class="text-sm text-gray-500">{i.t("Cargando…", "Loading…")}</p> }.into_any();
                }
                if list.is_empty() {
                    return view! { <p class="text-sm text-gray-500 py-4">{i.t("Nada aquí.", "Nothing here.")}</p> }.into_any();
                }
                view! {
                    <ul class="divide-y divide-gray-100">
                        {list.into_iter().map(|p| view! { <Submission p=p on_removed=on_removed /> }).collect_view()}
                    </ul>
                }
                .into_any()
            }}
        </section>
    }
}

#[component]
fn Submission(p: Value, on_removed: Callback<i64>) -> impl IntoView {
    let auth = Auth::use_ctx();
    let i = I18n::use_ctx();
    let navigate = use_navigate();
    let id = p["id"].as_i64().unwrap_or_default();
    let kind = p["kind"].as_str().unwrap_or_default().to_string();
    let status = p["status"].as_str().unwrap_or_default().to_string();
    let pending = status == "PE";
    let changeable = pending && matches!(kind.as_str(), "ED" | "NW");
    let place = place_of(&p);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    let thumb = RwSignal::new(None::<String>);
    let has_photo = p["has_photo"].as_bool() == Some(true);
    if has_photo {
        spawn_local(async move {
            let shown = auth_image_url(auth, &url(&format!("{id}/photo/?size=thumb"))).await;
            if thumb.try_set(shown.clone()).is_some()
                && let Some(u) = shown
            {
                let _ = web_sys::Url::revoke_object_url(&u); // the card is gone
            }
        });
    }
    on_cleanup(move || {
        if let Some(u) = thumb.try_get_untracked().flatten() {
            let _ = web_sys::Url::revoke_object_url(&u);
        }
    });

    let go = move |change: bool| {
        if let Some((lat, lon)) = place {
            request_map(MapRequest { id, lat, lon, change });
            navigate("/map", Default::default());
        }
    };
    let go2 = go.clone();
    let remove = move |_| {
        let ask = i.t(
            "¿Eliminar este envío? Nadie lo revisará y el árbol deja de verse amarillo.",
            "Withdraw this submission? Nobody will review it and the tree is no longer yellow.",
        );
        if !web_sys::window().and_then(|w| w.confirm_with_message(ask).ok()).unwrap_or(false) {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let resp = auth.send(|b| b.build().map_err(|e| e.to_string()), &url(&format!("{id}/")), "DELETE").await;
            busy.try_set(false);
            match resp.map(|r| r.status()) {
                Ok(204) => on_removed.run(id),
                Ok(409) => {
                    error.try_set(Some(i.t("Ya fue revisado: no se puede eliminar.", "It was already reviewed: it can no longer be withdrawn.").into()));
                }
                Err(e) if e == "401" => {}
                _ => {
                    error.try_set(Some(i.t("No se pudo eliminar. Intente de nuevo.", "Could not withdraw it. Try again.").into()));
                }
            }
        });
    };

    let (chip_es, chip_en, chip_class) = status_chip(&status);
    let tree = p["record"].as_i64().map(|r| format!("#{r}"));
    let title_kind = kind.clone();
    let p_summary = p.clone();
    let note = p["note"].as_str().filter(|n| !n.is_empty()).map(str::to_string);
    let review_error = p["error"].as_str().filter(|e| !e.is_empty() && status == "FA").map(str::to_string);
    let created = p["created_at"].as_str().map(short_datetime).unwrap_or_default();
    let reviewed = p["reviewed_at"].as_str().map(short_datetime);

    view! {
        <li class="flex gap-3 py-3">
            {has_photo.then(|| view! {
                <div class="h-16 w-16 shrink-0 overflow-hidden rounded-md bg-gray-100">
                    {move || thumb.get().map(|src| view! { <img src=src class="h-full w-full object-cover" alt="" /> })}
                </div>
            })}
            <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-2">
                    <span class="font-semibold text-gray-900">
                        {move || format!("{}{}", kind_label(&title_kind, i.is_es()), tree.as_ref().map(|t| format!(" · {t}")).unwrap_or_default())}
                    </span>
                    <span class=format!("rounded-full px-2 py-0.5 text-xs font-medium {chip_class}")>{move || i.t(chip_es, chip_en)}</span>
                </div>
                <p class="text-xs text-gray-500">
                    {move || match &reviewed {
                        Some(r) => format!("{} {created} · {} {r}", i.t("Enviado", "Sent"), i.t("revisado", "reviewed")),
                        None => format!("{} {created}", i.t("Enviado", "Sent")),
                    }}
                </p>
                <p class="mt-1 text-sm text-gray-700">{move || summary(&p_summary, i.is_es()).join(" · ")}</p>
                {note.map(|n| view! { <p class="mt-0.5 text-sm italic text-gray-600">{format!("“{n}”")}</p> })}
                {review_error.map(|e| view! { <p class="mt-0.5 text-xs text-red-700">{e}</p> })}
                {move || error.get().map(|e| view! { <p class="mt-1 text-xs text-red-700">{e}</p> })}
                <div class="mt-2 flex flex-wrap gap-2">
                    {changeable.then(|| {
                        let go = go.clone();
                        view! {
                            <button type="button" class=format!("{BTN} bg-primary-700 text-white hover:bg-primary-800")
                                disabled=move || busy.get() on:click=move |_| go(true)>
                                {move || i.t("Modificar en el mapa", "Change on the map")}
                            </button>
                        }
                    })}
                    {place.is_some().then(|| view! {
                        <button type="button" class=format!("{BTN} border border-gray-300 bg-white text-gray-800 hover:bg-gray-50")
                            on:click=move |_| go2(false)>
                            {move || i.t("Ver en el mapa", "See on the map")}
                        </button>
                    })}
                    {pending.then(|| view! {
                        <button type="button" class=format!("{BTN} border border-red-300 bg-white text-red-700 hover:bg-red-50")
                            disabled=move || busy.get() on:click=remove>
                            {move || i.t("Eliminar", "Withdraw")}
                        </button>
                    })}
                </div>
            </div>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summary_in_short() {
        let p = json!({"kind": "ED", "species": null, "dbh_cm": 40.0, "removal_reason": "FA", "lat": null});
        assert_eq!(summary(&p, true), vec!["DAP 40 cm", "Ya no existe: Caído"]);
        let n = json!({"kind": "NW", "species": 3, "species_name": "Ficus", "lat": 4.4, "total_height_m": 12.5});
        assert_eq!(summary(&n, false), vec!["Ficus", "Total height 12.5 m"]);
    }

    #[test]
    fn place_prefers_the_proposed_point() {
        assert_eq!(place_of(&json!({"lat": 1.0, "lon": 2.0, "tree_lat": 3.0, "tree_lon": 4.0})), Some((1.0, 2.0)));
        assert_eq!(place_of(&json!({"lat": null, "tree_lat": 3.0, "tree_lon": 4.0})), Some((3.0, 4.0)));
    }
}
