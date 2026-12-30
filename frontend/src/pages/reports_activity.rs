//! Reports page, for reviewers: how much the field team works (`fieldwork/activity/`).
//!
//! Summary figures, the proposals sent each week (stacked by what became of them) and
//! one row per member: who may send proposals, when they last signed in and sent
//! something, and how many of their proposals were approved, are pending or rejected.
//! Only the census database is used: the public's visits are in the server's access
//! report (deploy/stats.sh), not here.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::api::API_BASE;
use crate::auth::Auth;
use crate::i18n::I18n;

use super::reports::short_datetime;

const CARD: &str = "bg-white shadow rounded-lg p-6";
const TH: &str = "py-2 pr-3 text-left text-xs font-semibold uppercase tracking-wide text-gray-500";
const TD: &str = "py-2 pr-3 text-sm text-gray-800 tabular-nums";

/// The statuses stacked in each week's bar, bottom to top: (code, es, en, color).
/// Status colors: green done, amber waiting, gray turned down, red failed.
const STACK: [(&str, &str, &str, &str); 4] = [
    ("AP", "Aprobadas", "Approved", "#2f855a"),
    ("PE", "Pendientes", "Pending", "#d69e2e"),
    ("RJ", "Rechazadas", "Rejected", "#a0aec0"),
    ("FA", "Fallidas", "Failed", "#c53030"),
];

const PERIODS: [u32; 4] = [4, 12, 26, 52];

fn n(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or(0)
}

/// `2026-12-28` -> `28/12`.
fn day_month(iso: &str) -> String {
    let parts: Vec<&str> = iso.split('-').collect();
    match parts.as_slice() {
        [_, m, d] => format!("{d}/{m}"),
        _ => iso.to_string(),
    }
}

#[component]
pub fn TeamActivity() -> impl IntoView {
    let auth = Auth::use_ctx();
    let i = I18n::use_ctx();
    let weeks = RwSignal::new(12u32);
    let data = RwSignal::new(None::<Value>);
    let error = RwSignal::new(None::<String>);

    Effect::new(move |_| {
        let w = weeks.get();
        spawn_local(async move {
            match auth.get_json(&format!("{API_BASE}/api/v1/fieldwork/activity/?weeks={w}")).await {
                Ok(v) => {
                    data.try_set(Some(v));
                    error.try_set(None);
                }
                Err(e) if e == "401" => {}
                Err(e) => {
                    error.try_set(Some(format!("{}: {e}", i.t("No se pudo cargar la actividad", "Could not load the activity"))));
                }
            }
        });
    });

    view! {
        <section class=format!("{CARD} mb-6")>
            <div class="flex flex-wrap items-start justify-between gap-3 mb-4">
                <div>
                    <h2 class="text-lg font-semibold text-gray-900">{move || i.t("Actividad del equipo de campo", "Field team activity")}</h2>
                    <p class="text-sm text-gray-500">
                        {move || i.t(
                            "Propuestas enviadas desde el mapa y qué pasó con ellas.",
                            "Proposals sent from the map and what became of them.",
                        )}
                    </p>
                </div>
                <div class="inline-flex rounded-md border border-gray-300 overflow-hidden text-sm" role="group">
                    {PERIODS
                        .into_iter()
                        .map(|w| {
                            view! {
                                <button
                                    type="button"
                                    class=move || {
                                        if weeks.get() == w {
                                            "px-3 py-1.5 bg-primary-700 text-white font-medium"
                                        } else {
                                            "px-3 py-1.5 bg-white text-gray-700 hover:bg-gray-50"
                                        }
                                    }
                                    aria-pressed=move || (weeks.get() == w).to_string()
                                    on:click=move |_| weeks.set(w)
                                >
                                    {move || format!("{w} {}", i.t("sem", "wk"))}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </div>
            {move || error.get().map(|e| view! { <p class="text-sm text-red-700 mb-3">{e}</p> })}
            {move || match data.get() {
                None => view! { <p class="text-sm text-gray-500">{i.t("Cargando…", "Loading…")}</p> }.into_any(),
                Some(v) => view! { <Summary data=v.clone() /> <WeeklyBars data=v.clone() /> <Members data=v /> }.into_any(),
            }}
        </section>
    }
}

#[component]
fn Summary(data: Value) -> impl IntoView {
    let i = I18n::use_ctx();
    let t = &data["totals"];
    let tiles = [
        (n(t, "sent"), "Propuestas enviadas", "Proposals sent"),
        (n(t, "approved"), "Aprobadas", "Approved"),
        (n(t, "trees"), "Árboles actualizados", "Trees updated"),
        (n(t, "active_members"), "Personas activas", "Active people"),
        (n(t, "pending_now"), "Pendientes hoy", "Pending today"),
    ];
    view! {
        <div class="grid grid-cols-2 sm:grid-cols-5 gap-3 mb-5">
            {tiles
                .into_iter()
                .map(|(value, es, en)| {
                    view! {
                        <div class="rounded-md border border-gray-200 px-3 py-2">
                            <div class="text-2xl font-semibold text-gray-900 tabular-nums">{value}</div>
                            <div class="text-xs text-gray-500">{move || i.t(es, en)}</div>
                        </div>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// Stacked bars, one per week. The bars are an SVG stretched to the card's width; the
/// labels are HTML on top, so text keeps its size on a phone and on a wide screen. Each
/// segment's tooltip gives its count.
#[component]
fn WeeklyBars(data: Value) -> impl IntoView {
    let i = I18n::use_ctx();
    let weeks = data["weeks"].as_array().cloned().unwrap_or_default();
    let count = weeks.len().max(1);
    let max = weeks.iter().map(|w| n(w, "total")).max().unwrap_or(0).max(1) as f64;
    // Percent of the chart's height the tallest bar takes: room above it for its total.
    let scale = 86.0 / max;
    let slot = 100.0 / count as f64;
    let gap = if count > 20 { 0.2 } else { 0.3 };
    // Label every week when few, else about six labels.
    let step = (count / 6).max(1);
    let empty = weeks.iter().all(|w| n(w, "total") == 0);

    let bars = weeks
        .iter()
        .enumerate()
        .map(|(k, w)| {
            let week = w["week"].as_str().unwrap_or("").to_string();
            let mut base = 100.0;
            STACK
                .iter()
                .filter(|(code, ..)| n(w, code) > 0)
                .map(|&(code, es, en, color)| {
                    let value = n(w, code);
                    let h = value as f64 * scale;
                    base -= h;
                    let label = format!("{} {}: {value}", day_month(&week), i.t(es, en));
                    view! {
                        // A thin surface line between stacked segments.
                        <rect x=k as f64 + gap / 2.0 y=base width=1.0 - gap height=h fill=color
                            stroke="white" stroke-width="1" vector-effect="non-scaling-stroke">
                            <title>{label}</title>
                        </rect>
                    }
                })
                .collect_view()
        })
        .collect_view();

    let totals = weeks
        .iter()
        .enumerate()
        .filter(|(_, w)| n(w, "total") > 0)
        .map(|(k, w)| {
            let style = format!(
                "left:{:.3}%;bottom:{:.3}%;width:{slot:.3}%",
                k as f64 * slot,
                n(w, "total") as f64 * scale,
            );
            view! { <span class="absolute text-center text-xs text-gray-600 tabular-nums" style=style>{n(w, "total")}</span> }
        })
        .collect_view();

    let ticks = weeks
        .iter()
        .enumerate()
        .filter(|(k, _)| {
            let last = k + 1 == count;
            // The last week is always labelled; a regular label too close to it is dropped.
            last || (k % step == 0 && count - 1 - k > step.div_ceil(2))
        })
        .map(|(k, w)| {
            let center = (k as f64 + 0.5) * slot;
            let style = match k {
                0 => "left:0".to_string(),
                _ if k + 1 == count => "right:0".to_string(),
                _ => format!("left:{center:.3}%;transform:translateX(-50%)"),
            };
            view! { <span class="absolute text-xs text-gray-500" style=style>{day_month(w["week"].as_str().unwrap_or(""))}</span> }
        })
        .collect_view();

    view! {
        <div class="mb-5">
            <div class="flex flex-wrap items-center gap-x-4 gap-y-1 mb-2 text-xs text-gray-600">
                <span class="font-medium text-gray-800">{move || i.t("Propuestas por semana", "Proposals per week")}</span>
                {STACK
                    .iter()
                    .map(|&(_, es, en, color)| {
                        view! {
                            <span class="inline-flex items-center gap-1">
                                <span class="inline-block w-2.5 h-2.5 rounded-sm" style=format!("background:{color}")></span>
                                {move || i.t(es, en)}
                            </span>
                        }
                    })
                    .collect_view()}
            </div>
            {if empty {
                view! {
                    <p class="text-sm text-gray-500 py-6 text-center border border-dashed border-gray-200 rounded-md">
                        {move || i.t("Ninguna propuesta en este periodo.", "No proposals in this period.")}
                    </p>
                }
                    .into_any()
            } else {
                view! {
                    <div class="relative h-40 border-b border-gray-200">
                        <svg viewBox=format!("0 0 {count} 100") preserveAspectRatio="none" class="absolute inset-0 w-full h-full"
                            role="img" aria-label=move || i.t("Propuestas por semana", "Proposals per week")>
                            {bars}
                        </svg>
                        {totals}
                    </div>
                    <div class="relative h-5 mt-1">{ticks}</div>
                }
                    .into_any()
            }}
        </div>
    }
}

#[component]
fn Members(data: Value) -> impl IntoView {
    let i = I18n::use_ctx();
    let members = data["members"].as_array().cloned().unwrap_or_default();
    let date = |v: &Value| v.as_str().map(short_datetime).unwrap_or_else(|| "—".to_string());
    let rows = members
        .iter()
        .map(|m| {
            let user = m["username"].as_str().unwrap_or("").to_string();
            // The username below only when there is a full name above it.
            let (name, user) = match m["name"].as_str().filter(|s| !s.is_empty()) {
                Some(full) => (full.to_string(), user),
                None => (user, String::new()),
            };
            let inactive = !m["active"].as_bool().unwrap_or(true);
            let in_period = n(m, "in_period");
            view! {
                <tr class=if inactive { "border-b border-gray-100 opacity-60" } else { "border-b border-gray-100" }>
                    <td class="py-2 pr-3 text-sm">
                        <div class="font-medium text-gray-900">{name}</div>
                        <div class="text-xs text-gray-500">
                            {user}
                            {inactive.then(|| view! { " · " {move || i.t("desactivado", "disabled")} })}
                        </div>
                    </td>
                    <td class=TD>{date(&m["last_login"])}</td>
                    <td class=TD>{date(&m["last_sent"])}</td>
                    <td class=format!("{TD} font-semibold")>{in_period}</td>
                    <td class=TD>{n(m, "total")}</td>
                    <td class=format!("{TD} text-green-800")>{n(m, "AP")}</td>
                    <td class=format!("{TD} text-amber-700")>{n(m, "PE")}</td>
                    <td class=format!("{TD} text-gray-500")>{n(m, "RJ") + n(m, "FA")}</td>
                    <td class=TD>{n(m, "reviewed")}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <h3 class="text-sm font-medium text-gray-800 mb-1">{move || i.t("Personas", "People")}</h3>
        <div class="overflow-x-auto">
            <table class="min-w-full">
                <thead>
                    <tr class="border-b border-gray-200">
                        <th class=TH>{move || i.t("Persona", "Person")}</th>
                        <th class=TH>{move || i.t("Último ingreso", "Last sign-in")}</th>
                        <th class=TH>{move || i.t("Última propuesta", "Last proposal")}</th>
                        <th class=TH>{move || i.t("En el periodo", "In period")}</th>
                        <th class=TH>{move || i.t("Total", "Total")}</th>
                        <th class=TH>{move || i.t("Aprobadas", "Approved")}</th>
                        <th class=TH>{move || i.t("Pendientes", "Pending")}</th>
                        <th class=TH>{move || i.t("Rechazadas", "Rejected")}</th>
                        <th class=TH title=move || i.t("Propuestas que esta persona revisó", "Proposals this person reviewed")>
                            {move || i.t("Revisó", "Reviewed")}
                        </th>
                    </tr>
                </thead>
                <tbody>{rows}</tbody>
            </table>
        </div>
        {members.is_empty().then(|| view! {
            <p class="text-sm text-gray-500 mt-2">
                {move || i.t(
                    "Nadie tiene permiso de enviar propuestas todavía. Agrégalos al grupo «Técnicos de campo» en el admin.",
                    "Nobody may send proposals yet. Add them to the \"Técnicos de campo\" group in the admin.",
                )}
            </p>
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn week_labels() {
        assert_eq!(day_month("2026-12-28"), "28/12");
        assert_eq!(day_month("raro"), "raro");
    }
}
