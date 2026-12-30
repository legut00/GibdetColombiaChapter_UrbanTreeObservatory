"""Approved field edits as rows of the base CSVs (``backend/data/csv``), to update them."""

import csv
import io
import zipfile

from .models import FieldProposal
from .services import neighborhood_conflict

BIODIVERSITY = [
    "code_record",
    "common_name",
    "latitude",
    "longitude",
    "elevation_m",
    "registered_by",
    "date_event",
    "site_id",
    "species_id",
    "hood_id",
]
MEASUREMENTS = [
    "record_code",
    "measurement_date_event",
    "measurement_name",
    "measurement_value",
    "measurement_method",
    "measurement_unit",
]
CHANGES = [
    "proposal_id",
    "kind",
    "code_record",
    "previous_latitude",
    "previous_longitude",
    "latitude",
    "longitude",
    "reported_hood_id",
    "hood_conflict",
    "photo",
    "note",
    "submitted_by",
    "submitted_at",
    "approved_by",
    "approved_at",
]


def _csv(header, rows):
    buf = io.StringIO()
    writer = csv.writer(buf, lineterminator="\n")
    writer.writerow(header)
    writer.writerows(rows)
    return buf.getvalue()


def build_zip(queryset):
    """A zip with ``biodiversity.csv`` (rows to add or replace, by ``code_record``, with
    the base file's columns), ``measurements.csv`` (rows to add) and ``cambios.csv`` (one
    row per proposal: what changed, who sent and approved it). Only applied proposals."""
    applied = (
        queryset.filter(status=FieldProposal.Status.APPLIED, record__isnull=False)
        .select_related("record", "submitted_by", "reviewed_by")
        .order_by("reviewed_at", "id")
    )
    trees, measures, changes, seen = [], [], [], set()
    for p in applied:
        r = p.record
        if p.kind != FieldProposal.Kind.PHOTO and r.pk not in seen:
            seen.add(r.pk)
            trees.append(
                [
                    r.pk,
                    r.common_name or "",
                    r.location.y,
                    r.location.x,
                    r.elevation_m if r.elevation_m is not None else "",
                    r.recorded_by,
                    r.date.isoformat() if r.date else "",
                    r.site_id or "",
                    r.species_id,
                    r.neighborhood_id,
                ]
            )
        if p.kind == FieldProposal.Kind.NEW:
            date = r.date.isoformat() if r.date else ""
            if p.total_height_m is not None:
                measures.append([r.pk, date, "HT", p.total_height_m, "NR", "m"])
            if p.dbh_cm is not None:
                measures.append([r.pk, date, "DBH", p.dbh_cm, "NR", "cm"])
        conflict = neighborhood_conflict(p)
        changes.append(
            [
                p.pk,
                p.kind,
                r.pk,
                p.previous_location.y if p.previous_location else "",
                p.previous_location.x if p.previous_location else "",
                p.location.y if p.location else "",
                p.location.x if p.location else "",
                p.reported_neighborhood_id or "",
                conflict.pk if conflict else "",
                p.photo.name if p.photo else "",
                p.note,
                p.submitted_by.get_username(),
                p.created_at.isoformat(),
                p.reviewed_by.get_username() if p.reviewed_by else "",
                p.reviewed_at.isoformat() if p.reviewed_at else "",
            ]
        )
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("biodiversity.csv", _csv(BIODIVERSITY, trees))
        z.writestr("measurements.csv", _csv(MEASUREMENTS, measures))
        z.writestr("cambios.csv", _csv(CHANGES, changes))
    return out.getvalue(), len(changes)
