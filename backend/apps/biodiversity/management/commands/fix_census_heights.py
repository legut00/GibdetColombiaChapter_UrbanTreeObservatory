"""Correct census total heights that the 2025 cleaning took from the canopy height map.

    python manage.py fix_census_heights [--file PATH] [--dry-run]

The 2025 cleaning of the Cortolima census replaced about 18,900 total heights with the
mean of Meta's canopy height map (not yet aligned, ~10 m off) within 2 m of the point,
or raised them to the trunk height. Checked against hypsometer heights (Torres, 2025)
those values are no better than chance; the raw census value with its decimal point
put back is as good as the rest of the census. The file (default
``apps/biodiversity/data/census_height_fixes.csv``, prepared in the research project,
notebook 00, section 4.6) has the columns ``id, ht_2025, ht_new, origin_2025, rule``.

Only the census measurement (no study) of attribute HT is changed, and only when it
still holds ``ht_2025``; a value already equal to ``ht_new`` is left alone, so running it
again changes nothing. Any other value, or a missing tree or measurement, stops the
command before anything is written. Afterwards run ``compute_ecosystem_services``.
"""

import csv
import math
from pathlib import Path

from django.core.management.base import BaseCommand, CommandError
from django.db import transaction
from django.utils import timezone

from apps.reports.models import Measurement

DEFAULT_FILE = Path(__file__).resolve().parents[2] / "data" / "census_height_fixes.csv"
COLUMNS = ["id", "ht_2025", "ht_new", "origin_2025", "rule"]
TOLERANCE = 0.01  # m


def read_rows(path):
    """Validated rows ``{id: (ht_2025, ht_new)}``; raises CommandError."""
    with open(path, encoding="utf-8-sig", newline="") as f:
        reader = csv.DictReader(f)
        if reader.fieldnames != COLUMNS:
            raise CommandError(f"Columns must be {COLUMNS}, found {reader.fieldnames}.")
        rows, problems = {}, []
        for line, row in enumerate(reader, start=2):
            try:
                tree_id = int(row["id"])
                old, new = float(row["ht_2025"]), float(row["ht_new"])
            except ValueError:
                problems.append(f"line {line}: bad number in {row}")
                continue
            if not 0 < new <= 60:
                problems.append(f"line {line}: implausible height {new}")
            if tree_id in rows:
                problems.append(f"line {line}: id {tree_id} is repeated")
            rows[tree_id] = (old, new)
    if problems:
        raise CommandError("Nothing was changed:\n  " + "\n  ".join(problems))
    return rows


class Command(BaseCommand):
    help = "Correct census total heights taken from the canopy height map in 2025."

    def add_arguments(self, parser):
        parser.add_argument("--file", type=Path, default=DEFAULT_FILE)
        parser.add_argument(
            "--dry-run", action="store_true", help="Report without writing."
        )

    def handle(self, *args, file, dry_run, **options):
        rows = read_rows(file)
        heights = {
            m.biodiversity_record_id: m
            for m in Measurement.all_objects.filter(
                biodiversity_record_id__in=rows,
                attribute=Measurement.MeasuredAttribute.TOTAL_HEIGHT,
                study__isnull=True,
            )
        }
        changed, done, problems = [], 0, []
        for tree_id, (old, new) in rows.items():
            m = heights.get(tree_id)
            if m is None:
                problems.append(f"id {tree_id}: no census height")
            elif math.isclose(m.value, new, abs_tol=TOLERANCE):
                done += 1
            elif math.isclose(m.value, old, abs_tol=TOLERANCE):
                m.value = new
                changed.append(m)
            else:
                problems.append(
                    f"id {tree_id}: height is {m.value}, expected {old} (2025) or {new}"
                )
        if problems:
            raise CommandError("Nothing was changed:\n  " + "\n  ".join(problems[:50]))

        if changed and not dry_run:
            now = timezone.now()
            for m in changed:
                m.updated_at = now
            with transaction.atomic():
                Measurement.all_objects.bulk_update(
                    changed, ["value", "updated_at"], batch_size=2000
                )
        verb = "Would correct" if dry_run else "Corrected"
        self.stdout.write(
            f"{verb} {len(changed)} census heights ({done} already corrected)."
        )
        if changed and not dry_run:
            self.stdout.write("  Now run: python manage.py compute_ecosystem_services")
