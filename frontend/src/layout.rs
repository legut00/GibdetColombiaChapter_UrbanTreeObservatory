//! App shell: navbar + collapsible sidebar + content area.
//!
//! On a phone (below the `md` breakpoint, 768 px) the sidebar is hidden and the menu button
//! opens it as a drawer over the page; picking a page closes it.
//!
//! The map page follows its container's size, so folding the sidebar resizes the map.

use leptos::prelude::*;
use leptos_router::hooks::use_location;

use crate::app::RESTRICTED_PAGES;
use crate::auth::{Auth, UserMenu};
use crate::i18n::{I18n, LanguageSwitch};
use crate::viewer::{ImageViewer, Viewer};
use crate::workspace::Workspace;

const NAV_BASE: &str =
    "flex items-center px-4 py-2 text-gray-700 hover:bg-primary-50 transition-colors duration-200";
const NAV_ACTIVE: &str = "flex items-center px-4 py-2 text-gray-700 hover:bg-primary-50 transition-colors duration-200 bg-primary-50 text-primary-600";

const BTN: &str =
    "text-white hover:bg-primary-700 rounded-lg p-2 focus:outline-none focus:ring-2 focus:ring-primary-400";

/// The menu button: the bar's color, with a faint white edge so it reads as a button; the
/// icon and the word "Menú" side by side (the icon alone went unnoticed).
const MENU_BTN: &str = "flex items-center gap-1.5 shrink-0 text-white text-sm font-medium rounded-lg py-1.5 pl-1.5 pr-2.5 border border-white/40 bg-white/5 shadow-[inset_0_1px_0_rgba(255,255,255,0.25)] hover:bg-white/15 hover:border-white/70 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-white/80";

const ICON_BELL: &str = "M15 17h5l-1.405-1.405A2.032 2.032 0 0118 14.158V11a6.002 6.002 0 00-4-5.659V5a2 2 0 10-4 0v.341C7.67 6.165 6 8.388 6 11v3.159c0 .538-.214 1.055-.595 1.436L4 17h5m6 0v1a3 3 0 11-6 0v-1m6 0H9";

/// Hidden unless the `restricted-pages` feature is on (see `app::RESTRICTED_PAGES`).
const RESTRICTED_ROUTES: [&str; 1] = ["/alerts"];
/// Shown to logged-in staff users (and with the `restricted-pages` feature).
const STAFF_ROUTES: [&str; 1] = ["/reports"];

/// (route, Spanish label, English label, svg path), in sidebar order. Analysis holds the
/// former dashboard (first) and the indicators; Reports and Alerts show only when allowed.
const NAV_ITEMS: [(&str, &str, &str, &str); 7] = [
    ("/map", "Mapa", "Map", "M9 20l-5.447-2.724A1 1 0 013 16.382V5.618a1 1 0 011.447-.894L9 7m0 13l6-3m-6 3V7m6 10l4.553 2.276A1 1 0 0021 18.382V7.618a1 1 0 00-.553-.894L15 4m0 13V4m0 0L9 7"),
    ("/trees", "Árboles", "Trees", "M12 3a5 5 0 00-5 5 4 4 0 00.5 8h9a4 4 0 00.5-8 5 5 0 00-5-5zM12 21v-8m0 4l-3-2.5m3 .5l3-2.5M8 21h8"),
    ("/species", "Especies", "Species", "M12 6.253v13m0-13C10.832 5.477 9.246 5 7.5 5S4.168 5.477 3 6.253v13C4.168 18.477 5.754 18 7.5 18s3.332.477 4.5 1.253m0-13C13.168 5.477 14.754 5 16.5 5c1.747 0 3.332.477 4.5 1.253v13C19.832 18.477 18.247 18 16.5 18c-1.746 0-3.332.477-4.5 1.253"),
    ("/analytics", "Análisis", "Analysis", "M16 8v8m-4-5v5m-4-2v2m-2 4h12a2 2 0 002-2V6a2 2 0 00-2-2H6a2 2 0 00-2 2v12a2 2 0 002 2z"),
    ("/reports", "Reportes", "Reports", "M9 17v-2m3 2v-4m3 4v-6m2 10H7a2 2 0 01-2-2V5a2 2 0 012-2h5.586a1 1 0 01.707.293l5.414 5.414a1 1 0 01.293.707V19a2 2 0 01-2 2z"),
    ("/alerts", "Alertas", "Alerts", ICON_BELL),
    ("/about", "Acerca de", "About", "M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"),
];

#[component]
pub fn Layout(children: Children) -> impl IntoView {
    Viewer::provide();
    // What each page keeps while the user visits the others (open tree, filters, view).
    Workspace::provide();
    crate::pages::trees::TreesState::provide();
    let is_sidebar_open = RwSignal::new(false);
    let auth = Auth::use_ctx();
    let i = I18n::use_ctx();
    let menu_label = move || {
        if is_sidebar_open.get() { i.t("Cerrar menú", "Close menu") } else { i.t("Abrir menú", "Open menu") }
    };

    view! {
        // The page fills the screen (dvh: the visible height on phones, without the browser's
        // address bar); only the main content scrolls.
        <div class="h-[100dvh] flex flex-col overflow-hidden bg-gray-100">
            <ImageViewer />
            // Navbar
            // Above the map (Leaflet's panes and controls reach z-index 1000), so the user menu
            // opens over it; on a phone also above the open drawer, so its button closes it.
            <nav class="relative shrink-0 bg-primary-600 z-[1300] shadow-lg m-2 md:m-4 rounded-lg">
                <div class="px-2 py-2 md:px-4 md:py-3">
                    <div class="flex items-center justify-between gap-2">
                        // min-w-0: on a narrow phone the title wraps instead of pushing the
                        // language switch under the user button.
                        <div class="flex items-center min-w-0">
                            // Side-panel icon (a frame with the sidebar on the left; the arrow says
                            // whether it opens or closes) and the word "Menú". A light border sets
                            // it apart from the bar.
                            <button
                                type="button"
                                on:click=move |_| is_sidebar_open.update(|v| *v = !*v)
                                class=MENU_BTN
                                title=menu_label
                                aria-label=menu_label
                                aria-expanded=move || is_sidebar_open.get().to_string()
                            >
                                <svg xmlns="http://www.w3.org/2000/svg" class="h-6 w-6 shrink-0" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                                    <rect x="3" y="4" width="18" height="16" rx="2.5" />
                                    <path d="M9 4v16" />
                                    <path d=move || if is_sidebar_open.get() { "m16 10-2 2 2 2" } else { "m14 10 2 2-2 2" } />
                                </svg>
                                <span>{move || i.t("Menú", "Menu")}</span>
                            </button>
                            // Coat of arms of Ibagué: the observatory is about this city's trees.
                            <img
                                src="/assets/escudo_ibague.png"
                                alt=move || i.t("Escudo de Ibagué", "Coat of arms of Ibagué")
                                class="h-8 sm:h-10 w-auto shrink-0 ml-2 sm:ml-4 max-[379px]:hidden"
                            />
                            <span class="min-w-0 text-white text-sm sm:text-xl font-semibold leading-tight ml-2 sm:ml-3">
                                {move || i.t("Observatorio del Arbolado Urbano de Ibagué", "Urban Tree Observatory of Ibagué")}
                            </span>
                            <div class="shrink-0 ml-2 sm:ml-4"><LanguageSwitch /></div>
                        </div>

                        <div class="flex items-center shrink-0 space-x-2 sm:space-x-4">
                            // Notifications belong to the Alerts page (restricted, see app.rs).
                            {RESTRICTED_PAGES.then(|| view! {
                                <button class=BTN>
                                    <svg xmlns="http://www.w3.org/2000/svg" class="h-6 w-6" fill="none" viewBox="0 0 24 24" stroke="currentColor">
                                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d=ICON_BELL />
                                    </svg>
                                </button>
                            })}
                            <UserMenu button_class=BTN />
                        </div>
                    </div>
                </div>
            </nav>

            <div class="flex flex-1 min-h-0 gap-2 md:gap-4 mx-2 md:mx-4">
                // Phone: a dimmed backdrop behind the open drawer closes it.
                <Show when=move || is_sidebar_open.get()>
                    <div class="fixed inset-0 z-[1150] bg-black/30 md:hidden" on:click=move |_| is_sidebar_open.set(false)></div>
                </Show>
                // Sidebar: a drawer above everything (Leaflet's controls are at z-index 1000)
                // on a phone, a column on wider screens.
                <aside class=move || {
                    if is_sidebar_open.get() {
                        "fixed inset-y-0 left-0 z-[1200] w-64 shrink-0 overflow-y-auto bg-white pt-20 shadow-xl transition-all duration-300 md:static md:z-auto md:pt-0 md:shadow md:rounded-lg"
                    } else {
                        "hidden md:block w-16 shrink-0 bg-white shadow transition-all duration-300 rounded-lg"
                    }
                }>
                    <nav class="mt-4 space-y-2">
                        {NAV_ITEMS
                            .into_iter()
                            .filter(|(href, ..)| RESTRICTED_PAGES || !RESTRICTED_ROUTES.contains(href))
                            .map(|(href, es, en, d)| {
                                let staff_only = !RESTRICTED_PAGES && STAFF_ROUTES.contains(&href);
                                view! {
                                    <Show when=move || !staff_only || auth.is_staff() || auth.can_edit_in_field()>
                                        <NavItem href es en d open=is_sidebar_open />
                                    </Show>
                                }
                            })
                            .collect_view()}
                    </nav>
                </aside>

                // Main content
                <main class="flex-1 min-w-0 overflow-y-auto transition-all duration-300">
                    {children()}
                </main>
            </div>

            // Footer: the "made by" badge (the pattern of Webflow's or Framer's corner badge),
            // in its own strip so it never covers the map's controls or attribution. Always at
            // the bottom whatever the page shows; the emblem and the LEGUT wordmark in its
            // brand colors make it recognizable without shouting.
            <footer class="shrink-0 flex justify-center md:justify-end px-2 md:px-4 py-1.5">
                <a href="https://legut.org/?utm_source=observatorio_arbolado_ibague&utm_medium=referral&utm_campaign=credito_pie"
                    target="_blank" rel="noopener"
                    title=move || i.t("Visitar legut.org", "Visit legut.org")
                    class="group inline-flex items-center gap-1.5 rounded-full border border-gray-200 bg-white py-0.5 pl-1 pr-3 text-xs text-gray-600 shadow-sm transition hover:-translate-y-px hover:border-gray-300 hover:shadow focus:outline-none focus-visible:ring-2 focus-visible:ring-primary-500">
                    <img src="/assets/legut-emblema.webp" alt="" aria-hidden="true" class="h-5 w-auto" />
                    <span>{move || i.t("Desarrollado por", "Developed by")}</span>
                    <span class="font-bold tracking-wide underline decoration-transparent underline-offset-2 transition-colors group-hover:decoration-current">
                        <span class="text-[#008A00]">"LEG"</span><span class="text-[#0284C7]">"UT"</span>
                    </span>
                </a>
            </footer>
        </div>
    }
}

/// Sidebar link; highlighted with `bg-primary-50 text-primary-600` when its route is active.
/// A plain `<a>` is intercepted by leptos_router for client-side navigation.
#[component]
fn NavItem(
    href: &'static str,
    es: &'static str,
    en: &'static str,
    d: &'static str,
    open: RwSignal<bool>,
) -> impl IntoView {
    let location = use_location();
    let i = I18n::use_ctx();
    // Non-exact matching: also active on nested paths (prefix by URL segment).
    let class = move || {
        let path = location.pathname.get();
        if path == href || path.starts_with(&format!("{href}/")) {
            NAV_ACTIVE
        } else {
            NAV_BASE
        }
    };

    // On a phone the sidebar is a drawer over the page: close it once a page is picked.
    let close_on_phone = move |_| {
        let narrow = web_sys::window()
            .and_then(|w| w.inner_width().ok())
            .and_then(|w| w.as_f64())
            .is_some_and(|w| w < 768.0);
        if narrow {
            open.set(false);
        }
    };

    view! {
        <a href=href class=class title=move || i.t(es, en) on:click=close_on_phone>
            <svg xmlns="http://www.w3.org/2000/svg" class="h-6 w-6" fill="none" viewBox="0 0 24 24" stroke="currentColor">
                <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d=d />
            </svg>
            <span class=move || if open.get() { "ml-2" } else { "ml-2 hidden" }>{move || i.t(es, en)}</span>
        </a>
    }
}
