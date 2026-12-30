"""Add the census trees that the first import left out, from a versioned CSV.

    python manage.py load_missing_census_trees [--file PATH] [--dry-run]

The cleaning of the Cortolima census gave each tree the integer of its ``Codigo_Unico``
after removing every "a", so a second tree registered under the same number ("36a_F1")
got the same code as the first one ("36_F1") and only one of them was imported. The file
(default ``apps/biodiversity/data/missing_census_trees.csv``) holds the 52 trees that were
lost, already cleaned with the same rules as the rest of the census, under new ids after
the largest census id; the original Cortolima code is kept in ``note``. It is prepared in
the research project (notebook 00, section 4.5).

Each row creates one tree, its census measurements (HT, TH, DBH, CD, VO, WD; empty values
are skipped) and its census observation. A row whose id already exists is skipped, so
running it again changes nothing. The whole file is checked before anything is written:
a bad value or an unknown species, site or neighborhood stops the command with every
problem listed. Afterwards run ``compute_ecosystem_services``.
"""

import csv
import datetime
from pathlib import Path

from django.contrib.gis.geos import Point
from django.core.management.base import BaseCommand, CommandError
from django.db import transaction

from apps.biodiversity.models import BiodiversityRecord
from apps.places.models import Neighborhood, Site
from apps.reports.models import Measurement, Observation, refresh_latest
from apps.taxonomy.models import Species

DEFAULT_FILE = Path(__file__).resolve().parents[2] / "data" / "missing_census_trees.csv"
M = Measurement
MEASUREMENTS = {  # column: (unit, method), as in the census import
    "HT": (M.MeasurementUnit.METERS, M.MeasurementMethod.OPTICAL_ESTIMATION),
    "TH": (M.MeasurementUnit.METERS, M.MeasurementMethod.OPTICAL_ESTIMATION),
    "DBH": (M.MeasurementUnit.CENTIMETERS, M.MeasurementMethod.DIAMETER_TAPE),
    "CD": (M.MeasurementUnit.METERS, M.MeasurementMethod.OPTICAL_ESTIMATION),
    "VO": (M.MeasurementUnit.CUBIC_METERS, M.MeasurementMethod.VOLUME_EQUATION),
    "WD": (M.MeasurementUnit.GRAMS_PER_CUBIC_CM, M.MeasurementMethod.WOOD_DENSITY_DB),
}
OBSERVATION = (
    "physical_condition phytosanitary_status foliage_density aesthetic_value standing "
    "rd dm bbs ab ed pi ph pa hc hcf pd pe pp po cre crh cra coa ce civ crt crg cap "
    "r_vol r_cr r_ce"
).split()
COLUMNS = (
    (
        "id species_id site_id neighborhood_id common_name lon lat elevation_m date "
        "planting_site growth_phase photo_url note"
    ).split()
    + list(MEASUREMENTS)
    + OBSERVATION
)
PLANTING_SITES = set(BiodiversityRecord.PlantingSite.values) | {""}


def number(text):
    text = text.strip()
    return float(text) if text else None


def read_rows(path):
    """Validated rows as dicts; raises CommandError listing every problem."""
    with open(path, encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f)
        if reader.fieldnames != COLUMNS:
            raise CommandError(f"Columns must be {COLUMNS}, found {reader.fieldnames}.")
        rows, problems, seen = [], [], set()
        for line, row in enumerate(reader, start=2):
            try:
                tree = {
                    "id": int(row["id"]),
                    "species_id": int(row["species_id"]),
                    "site_id": int(row["site_id"]) if row["site_id"].strip() else None,
                    "neighborhood_id": int(row["neighborhood_id"]),
                    "location": Point(float(row["lon"]), float(row["lat"]), srid=4326),
                    "elevation_m": number(row["elevation_m"]),
                    "date": datetime.date.fromisoformat(row["date"].strip()),
                    "growth_phase": int(row["growth_phase"]),
                    "values": {k: number(row[k]) for k in MEASUREMENTS},
                }
            except ValueError as e:
                problems.append(f"line {line}: {e}")
                continue
            if tree["id"] in seen:
                problems.append(f"line {line}: id {tree['id']} is repeated")
            seen.add(tree["id"])
            if row["planting_site"] not in PLANTING_SITES:
                problems.append(
                    f"line {line}: unknown planting site {row['planting_site']!r}"
                )
            if not -76 < tree["location"].x < -75 or not 4 < tree["location"].y < 5:
                problems.append(f"line {line}: point outside Ibagué")
            tree.update(
                {
                    k: row[k].strip()
                    for k in ("common_name", "planting_site", "photo_url", "note")
                }
            )
            tree["observation"] = {k: row[k].strip() for k in OBSERVATION}
            rows.append(tree)
    for model, key in (
        (Species, "species_id"),
        (Site, "site_id"),
        (Neighborhood, "neighborhood_id"),
    ):
        wanted = {r[key] for r in rows if r[key] is not None}
        known = set(model.objects.filter(id__in=wanted).values_list("id", flat=True))
        problems += [f"{key} {i} does not exist" for i in sorted(wanted - known)]
    if problems:
        raise CommandError("Nothing was changed:\n  " + "\n  ".join(problems))
    return rows


class Command(BaseCommand):
    help = "Add the census trees that the first import left out (new ids)."

    def add_arguments(self, parser):
        parser.add_argument("--file", type=Path, default=DEFAULT_FILE)
        parser.add_argument(
            "--dry-run", action="store_true", help="Report without writing."
        )

    def handle(self, *args, file, dry_run, **options):
        rows = read_rows(file)
        existing = set(
            BiodiversityRecord.all_objects.filter(
                id__in=[r["id"] for r in rows]
            ).values_list("id", flat=True)
        )
        new = [r for r in rows if r["id"] not in existing]
        if new and not dry_run:
            with transaction.atomic():
                for r in new:
                    BiodiversityRecord.all_objects.create(
                        id=r["id"],
                        species_id=r["species_id"],
                        site_id=r["site_id"],
                        neighborhood_id=r["neighborhood_id"],
                        common_name=r["common_name"],
                        location=r["location"],
                        elevation_m=r["elevation_m"],
                        recorded_by="Cortolima",
                        date=r["date"],
                        planting_site=r["planting_site"],
                        system_comment=r["note"],
                    )
                Measurement.all_objects.bulk_create(
                    Measurement(
                        biodiversity_record_id=r["id"],
                        attribute=attribute,
                        value=value,
                        unit=MEASUREMENTS[attribute][0],
                        method=MEASUREMENTS[attribute][1],
                        date=r["date"],
                    )
                    for r in new
                    for attribute, value in r["values"].items()
                    if value is not None
                )
                Observation.all_objects.bulk_create(
                    Observation(
                        biodiversity_record_id=r["id"],
                        reproductive_condition="NR",
                        growth_phase=r["growth_phase"],
                        field_notes="NR",
                        accompanying_collectors="NR",
                        photo_url=r["photo_url"],
                        **r["observation"],
                    )
                    for r in new
                )
                refresh_latest([r["id"] for r in new])
        verb = "Would add" if dry_run else "Added"
        self.stdout.write(f"{verb} {len(new)} trees ({len(existing)} already loaded).")
        if new:
            self.stdout.write(f"  ids {new[0]['id']}–{new[-1]['id']}")
            if not dry_run:
                self.stdout.write(
                    "  Now run: python manage.py compute_ecosystem_services"
                )
