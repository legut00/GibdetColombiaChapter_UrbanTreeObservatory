import pytest
from django.core.management import CommandError, call_command

from apps.biodiversity.management.commands.load_missing_census_trees import COLUMNS
from apps.biodiversity.models import BiodiversityRecord
from apps.places.factories import NeighborhoodFactory, SiteFactory
from apps.reports.models import Measurement, Observation
from apps.taxonomy.factories import SpeciesFactory

OBS = {
    "physical_condition": "GO",
    "phytosanitary_status": "HE",
    "foliage_density": "ME",
    "aesthetic_value": "DE",
    "standing": "Y",
    "ed": "NR",
    "hc": "NR",
    "hcf": "NR",
    **dict.fromkeys("cre crh cra coa ce civ crt crg cap".split(), "N"),
    **dict.fromkeys("rd dm bbs ab pi ph pa pd pe pp po r_vol r_cr r_ce".split(), "0"),
}


def row(tree_id, species, site, hood, **changes):
    values = {
        "id": tree_id,
        "species_id": species.id,
        "site_id": site.id,
        "neighborhood_id": hood.id,
        "common_name": "Mango",
        "lon": -75.21,
        "lat": 4.43,
        "elevation_m": 1200,
        "date": "2014-09-01",
        "planting_site": "GS",
        "growth_phase": 1,
        "photo_url": "https://example.org/a.jpg",
        "note": "Cortolima 36a_F1",
        "HT": 11.0,
        "TH": 2.0,
        "DBH": 16.0,
        "CD": 6.0,
        "VO": "",
        "WD": 0.5,
        **OBS,
        **changes,
    }
    return ",".join(str(values[c]) for c in COLUMNS)


def write(tmp_path, *rows):
    path = tmp_path / "missing.csv"
    path.write_text("\n".join([",".join(COLUMNS), *rows]), encoding="utf-8")
    return path


@pytest.fixture
def refs(db):
    return SpeciesFactory(), SiteFactory(), NeighborhoodFactory()


def test_adds_tree_measurements_and_observation_once(tmp_path, refs):
    path = write(tmp_path, row(118801, *refs))

    call_command("load_missing_census_trees", file=path)
    call_command("load_missing_census_trees", file=path)  # second run changes nothing

    tree = BiodiversityRecord.all_objects.get(id=118801)
    assert (tree.planting_site, tree.recorded_by, str(tree.date)) == (
        "GS",
        "Cortolima",
        "2014-09-01",
    )
    assert "36a_F1" in tree.system_comment
    heights = Measurement.all_objects.filter(biodiversity_record=tree)
    assert sorted(heights.values_list("attribute", flat=True)) == [
        "CD",
        "DBH",
        "HT",
        "TH",
        "WD",
    ]
    assert all(heights.values_list("is_latest", flat=True))
    obs = Observation.all_objects.get(biodiversity_record=tree)
    assert (obs.phytosanitary_status, obs.growth_phase, obs.is_latest) == (
        "HE",
        1,
        True,
    )


def test_dry_run_writes_nothing(tmp_path, refs):
    call_command(
        "load_missing_census_trees",
        file=write(tmp_path, row(118801, *refs)),
        dry_run=True,
    )
    assert not BiodiversityRecord.all_objects.filter(id=118801).exists()


def test_bad_rows_stop_everything(tmp_path, refs):
    species, site, hood = refs
    path = write(
        tmp_path,
        row(118801, *refs),
        row(118802, *refs, planting_site="XX"),
        row(118803, *refs, species_id=999999),
    )
    with pytest.raises(CommandError) as error:
        call_command("load_missing_census_trees", file=path)
    assert "XX" in str(error.value) and "999999" in str(error.value)
    assert not BiodiversityRecord.all_objects.filter(id=118801).exists()
