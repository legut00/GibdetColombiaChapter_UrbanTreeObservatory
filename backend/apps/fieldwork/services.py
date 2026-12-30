"""Applying a reviewed field proposal to the census."""

from django.contrib.gis.geos import Point
from django.db import connection, transaction
from django.db.models import F
from django.utils import timezone
from django.utils.translation import gettext as _

from apps.biodiversity.models import BiodiversityRecord
from apps.places.models import Neighborhood
from apps.reports.models import Measurement

from .models import FieldProposal, TreePhoto


class ProposalError(Exception):
    """The proposal cannot be applied; the message says why."""


def neighborhood_at(point, fallback=True):
    """The barrio that contains ``point`` (EPSG:4326), else (with ``fallback``) the single
    "Desconocido" barrio, as file uploads do, else ``None``."""
    found = (
        Neighborhood.objects.filter(
            boundary__intersects=Point(point.x, point.y, srid=4326)
        )
        .order_by("id")
        .first()
    )
    if found or not fallback:
        return found
    unknown = list(Neighborhood.objects.filter(name__iexact="desconocido")[:2])
    return unknown[0] if len(unknown) == 1 else None


# Measurements a proposal can carry: (proposal field, attribute, unit).
MEASURES = (
    ("total_height_m", Measurement.MeasuredAttribute.TOTAL_HEIGHT, "m"),
    ("dbh_cm", Measurement.MeasuredAttribute.DIAMETER_BH, "cm"),
    ("trunk_height_m", Measurement.MeasuredAttribute.TRUNK_HEIGHT, "m"),
    ("crown_diameter_m", Measurement.MeasuredAttribute.CROWN_DIAMETER, "m"),
)
# Units the latest measurement may come in, converted to the proposal's unit.
_TO_UNIT = {("cm", "m"): 0.01, ("m", "cm"): 100.0}


def current_values(record):
    """What the census says of the tree today, in the proposal's fields: the editor shows
    it next to each box and the review tray next to each proposed value."""
    latest = {}
    rows = record.measurements.filter(
        attribute__in=[attr for _f, attr, _u in MEASURES]
    ).order_by(F("date").desc(nulls_last=True), "-created_at", "-id")  # LATEST_ORDER
    for m in rows:
        latest.setdefault(m.attribute, m)
    measures = {}
    for field, attr, unit in MEASURES:
        m = latest.get(attr)
        if m is not None:
            value = m.value * _TO_UNIT.get((m.unit, unit), 1.0)
            measures[field] = round(value, 2)
        else:
            measures[field] = None
    species = record.species
    return {
        "species": species.id if species else None,
        "species_name": species.scientific_name if species else None,
        "common_name": record.common_name or "",
        "planting_site": record.planting_site,
        "neighborhood": record.neighborhood.name if record.neighborhood_id else None,
        "lat": record.location.y if record.location else None,
        "lon": record.location.x if record.location else None,
        "status": record.status,
        **measures,
    }


def apply(proposal_id, user):
    """Approve the proposal and write it to the census, all or nothing.

    The proposal row is locked while it is applied, so two reviewers approving at once do
    not apply it twice. If writing fails, nothing of the census changes: the proposal is
    marked ``FAILED`` with the error and can be approved again. Approving an applied
    proposal does nothing (returns it unchanged).
    """
    try:
        with transaction.atomic():
            p = FieldProposal.objects.select_for_update().get(pk=proposal_id)
            if p.status == FieldProposal.Status.APPLIED:
                return p
            if p.status == FieldProposal.Status.REJECTED:
                raise ProposalError(_("A rejected proposal cannot be approved."))
            _write(p, user)
            p.status = FieldProposal.Status.APPLIED
            p.reviewed_by = user
            p.reviewed_at = timezone.now()
            p.error = ""
            p.save()
            return p
    except Exception as exc:  # noqa: BLE001 - every failure keeps the proposal
        FieldProposal.objects.filter(pk=proposal_id).exclude(
            status__in=[FieldProposal.Status.APPLIED, FieldProposal.Status.REJECTED]
        ).update(
            status=FieldProposal.Status.FAILED,
            error=str(exc) or exc.__class__.__name__,
            updated_at=timezone.now(),
        )
        raise


def reject(proposal_id, user):
    """Mark a pending or failed proposal as rejected (the census is not touched)."""
    return FieldProposal.objects.filter(
        pk=proposal_id,
        status__in=[FieldProposal.Status.PENDING, FieldProposal.Status.FAILED],
    ).update(
        status=FieldProposal.Status.REJECTED,
        reviewed_by=user,
        reviewed_at=timezone.now(),
        updated_at=timezone.now(),
    )


def _write(p, user):
    kinds = FieldProposal.Kind
    if p.kind == kinds.NEW:
        record = _create_tree(p, user)
    else:
        if p.record_id is None:
            raise ProposalError(_("The tree of this proposal no longer exists."))
        record = BiodiversityRecord.all_objects.select_for_update().get(pk=p.record_id)
        if record.status != BiodiversityRecord.Status.ACTIVE:
            raise ProposalError(_("The tree was marked as removed."))
        if p.kind == kinds.RELOCATE:
            _relocate(p, record)
        elif p.kind == kinds.EDIT:
            _edit(p, record)
    if p.photo:
        TreePhoto.objects.get_or_create(
            proposal=p,
            defaults={
                "record": record,
                "image": p.photo.name,
                "thumbnail": p.thumbnail.name,
                "taken_by": p.submitted_by,
            },
        )


def _create_tree(p, user):
    # A previous approval created the tree but failed later: the whole transaction was
    # rolled back, so ``record`` is only set when the tree really exists.
    if p.record_id is not None:
        return p.record
    if p.species_id is None or p.location is None:
        raise ProposalError(_("A new tree needs a species and a location."))
    hood = p.reported_neighborhood or neighborhood_at(p.location)
    if hood is None:
        raise ProposalError(_("No barrio contains this location."))
    _catch_up_id_sequence()
    record = BiodiversityRecord.all_objects.create(
        species_id=p.species_id,
        common_name=p.common_name or None,
        neighborhood=hood,
        location=Point(p.location.x, p.location.y, srid=4326),
        planting_site=p.planting_site,
        recorded_by=(p.submitted_by.get_username())[:50],
        date=timezone.localdate(p.created_at),
    )
    p.record = record
    _add_measurements(p, record, record.date)
    return record


def _add_measurements(p, record, date):
    """One new measurement per value sent; the previous ones stay as history."""
    for field, attribute, unit in MEASURES:
        value = getattr(p, field)
        if value is not None:
            Measurement.objects.create(
                biodiversity_record=record,
                attribute=attribute,
                value=value,
                unit=unit,
                date=date,
            )


def _edit(p, record):
    """Write a record edit: only what the proposal sets changes. The values replaced are
    kept in ``previous_values`` (the measurements keep their own history)."""
    before = current_values(record)
    changed = {}
    fields = ["updated_at"]
    if p.species_id and p.species_id != record.species_id:
        changed["species"] = before["species_name"]
        record.species_id = p.species_id
        fields.append("species")
    if p.common_name and p.common_name != (record.common_name or ""):
        changed["common_name"] = before["common_name"]
        record.common_name = p.common_name
        fields.append("common_name")
    if p.planting_site and p.planting_site != record.planting_site:
        changed["planting_site"] = before["planting_site"]
        record.planting_site = p.planting_site
        fields.append("planting_site")
    if p.location is not None:
        hood = neighborhood_at(p.location)
        if hood is None:
            raise ProposalError(_("No barrio contains this location."))
        changed["location"] = [before["lat"], before["lon"]]
        p.previous_location = record.location
        record.location = Point(p.location.x, p.location.y, srid=4326)
        record.neighborhood = hood
        fields += ["location", "neighborhood"]
    for field, *_rest in MEASURES:
        if getattr(p, field) is not None:
            changed[field] = before[field]
    if p.removal_reason:
        changed["status"] = before["status"]
        record.status = BiodiversityRecord.Status.REMOVED
        record.removed_on = timezone.localdate(p.created_at)
        record.removal_reason = p.removal_reason
        record.removal_note = p.note
        fields += ["status", "removed_on", "removal_reason", "removal_note"]
    if len(fields) > 1:
        record.save(update_fields=fields)
    _add_measurements(p, record, timezone.localdate(p.created_at))
    p.previous_values = changed


def neighborhood_conflict(p):
    """For a new tree with a reported barrio: the barrio that contains its point, when
    it is a different one (a point outside every barrio is no conflict)."""
    if not (p.reported_neighborhood_id and p.location):
        return None
    at_point = neighborhood_at(p.location, fallback=False)
    if at_point and at_point.pk != p.reported_neighborhood_id:
        return at_point
    return None


def _catch_up_id_sequence():
    """Census trees keep their census code as ``id``, inserted explicitly: move the id
    sequence past the largest code if it is behind, so a new tree gets a free id."""
    table = BiodiversityRecord._meta.db_table
    with connection.cursor() as cursor:
        cursor.execute(
            f"""
            SELECT setval(pg_get_serial_sequence('{table}', 'id'), m.max_id)
            FROM (SELECT MAX(id) AS max_id FROM {table}) m,
                 pg_sequences s
            WHERE s.schemaname || '.' || s.sequencename =
                  pg_get_serial_sequence('{table}', 'id')
              AND m.max_id > COALESCE(s.last_value, 0)
            """
        )


def _relocate(p, record):
    if p.location is None:
        raise ProposalError(_("A relocation needs the new location."))
    hood = neighborhood_at(p.location)
    if hood is None:
        raise ProposalError(_("No barrio contains this location."))
    p.previous_location = record.location
    record.location = Point(p.location.x, p.location.y, srid=4326)
    record.neighborhood = hood
    fields = ["location", "neighborhood", "updated_at"]
    if p.planting_site:
        record.planting_site = p.planting_site
        fields.append("planting_site")
    record.save(update_fields=fields)
