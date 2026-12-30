//! What stays as the user left it while moving between pages, so the platform works as one
//! workspace: the tree open in the map's panel (the map's view itself is kept in the
//! browser, see `map::VIEW_KEY`), a tree the inventory asks the map to show and a species
//! it asks the catalog to open. The inventory keeps its own state (`trees::TreesState`).

use leptos::prelude::*;

use crate::pages::tree_panel::TreeRecord;

/// A tree for the map to show at its next opening: `(id, lat, lon)`.
pub type MapFocus = (i64, f64, f64);

#[derive(Clone, Copy)]
pub struct Workspace {
    /// The tree whose sheet is open in the map panel.
    pub map_tree: RwSignal<Option<TreeRecord>>,
    /// Set by the inventory's mini map: the map opens on this tree (instead of the user's
    /// last view) and opens its sheet. Taken once.
    pub map_focus: RwSignal<Option<MapFocus>>,
    /// Set by the inventory's tree sheet: the species catalog opens this species' card
    /// (by species id). Taken once.
    pub species_focus: RwSignal<Option<i64>>,
}

impl Workspace {
    pub fn provide() {
        provide_context(Workspace {
            map_tree: RwSignal::new(None),
            map_focus: RwSignal::new(None),
            species_focus: RwSignal::new(None),
        });
    }

    pub fn use_ctx() -> Self {
        expect_context::<Workspace>()
    }
}
