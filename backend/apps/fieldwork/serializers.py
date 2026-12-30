from django.contrib.gis.geos import Point
from django.utils.translation import gettext as _
from rest_framework import serializers

from apps.biodiversity.models import BiodiversityRecord
from apps.places.models import Neighborhood
from apps.taxonomy.models import Species

from .models import FieldProposal
from .services import neighborhood_at

MAX_PHOTO_BYTES = 15 * 1024 * 1024

# What a record edit may change; one of them (or a photo or a note) must be sent.
EDIT_FIELDS = (
    "species",
    "common_name",
    "planting_site",
    "location",
    "total_height_m",
    "dbh_cm",
    "trunk_height_m",
    "crown_diameter_m",
    "removal_reason",
)


def _measures():
    """Measurement boxes with plausible limits (both serializers)."""
    return {
        "total_height_m": serializers.FloatField(
            required=False, allow_null=True, min_value=0.1, max_value=80
        ),
        "dbh_cm": serializers.FloatField(
            required=False, allow_null=True, min_value=0.5, max_value=600
        ),
        "trunk_height_m": serializers.FloatField(
            required=False, allow_null=True, min_value=0.1, max_value=60
        ),
        "crown_diameter_m": serializers.FloatField(
            required=False, allow_null=True, min_value=0.1, max_value=60
        ),
    }


class FieldProposalSerializer(serializers.ModelSerializer):
    """A proposal sent from the phone (multipart, with the photo)."""

    record = serializers.PrimaryKeyRelatedField(
        queryset=BiodiversityRecord.objects.all(), required=False, allow_null=True
    )
    species = serializers.PrimaryKeyRelatedField(
        queryset=Species.objects.all(), required=False, allow_null=True
    )
    neighborhood = serializers.PrimaryKeyRelatedField(
        source="reported_neighborhood",
        queryset=Neighborhood.objects.all(),
        required=False,
        allow_null=True,
    )
    total_height_m, dbh_cm, trunk_height_m, crown_diameter_m = _measures().values()
    latitude = serializers.FloatField(
        write_only=True, required=False, min_value=-90, max_value=90
    )
    longitude = serializers.FloatField(
        write_only=True, required=False, min_value=-180, max_value=180
    )
    remove_photo = serializers.BooleanField(write_only=True, required=False)
    lat = serializers.SerializerMethodField()
    lon = serializers.SerializerMethodField()
    tree_lat = serializers.SerializerMethodField()
    tree_lon = serializers.SerializerMethodField()
    has_photo = serializers.SerializerMethodField()
    kind_display = serializers.CharField(source="get_kind_display", read_only=True)
    status_display = serializers.CharField(source="get_status_display", read_only=True)
    species_name = serializers.SerializerMethodField()

    class Meta:
        model = FieldProposal
        fields = [
            "id",
            "client_id",
            "kind",
            "kind_display",
            "status",
            "status_display",
            "record",
            "species",
            "species_name",
            "common_name",
            "planting_site",
            "neighborhood",
            "total_height_m",
            "dbh_cm",
            "trunk_height_m",
            "crown_diameter_m",
            "removal_reason",
            "latitude",
            "longitude",
            "lat",
            "lon",
            "tree_lat",
            "tree_lon",
            "photo",
            "remove_photo",
            "has_photo",
            "note",
            "error",
            "created_at",
            "reviewed_at",
            "previous_values",
        ]
        read_only_fields = [
            "status",
            "error",
            "created_at",
            "reviewed_at",
            "previous_values",
        ]
        # The phone sends its own id; uniqueness is handled by the view (idempotent).
        extra_kwargs = {"client_id": {"validators": []}}

    def get_lat(self, obj):
        return obj.location.y if obj.location else None

    def get_lon(self, obj):
        return obj.location.x if obj.location else None

    def get_tree_lat(self, obj):
        return obj.record.location.y if obj.record_id and obj.record.location else None

    def get_tree_lon(self, obj):
        return obj.record.location.x if obj.record_id and obj.record.location else None

    def get_has_photo(self, obj):
        return bool(obj.photo)

    def get_species_name(self, obj):
        species = obj.species or (obj.record.species if obj.record_id else None)
        return species.scientific_name if species else None

    def validate_photo(self, photo):
        if photo.size > MAX_PHOTO_BYTES:
            raise serializers.ValidationError(_("The photo is larger than 15 MB."))
        return photo

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        if self.instance is not None and not isinstance(self.instance, list):
            # Changing a sent proposal: its kind, tree and id stay as they were.
            for name in ("client_id", "kind", "record"):
                self.fields[name].read_only = True

    def _keep_from_instance(self, attrs):
        """When changing a sent proposal: its kind and tree, and whether its photo stays
        (True when it does, so that it counts as something proposed)."""
        remove_photo = attrs.pop("remove_photo", False)
        if self.instance is None:
            return False
        attrs["kind"] = self.instance.kind
        attrs["record"] = self.instance.record
        if remove_photo:
            attrs["photo"] = None
            return False
        return "photo" not in attrs and bool(self.instance.photo)

    def validate(self, attrs):
        kept = self._keep_from_instance(attrs)
        lat, lon = attrs.pop("latitude", None), attrs.pop("longitude", None)
        if (lat is None) != (lon is None):
            raise serializers.ValidationError(_("Send both latitude and longitude."))
        if lat is not None:
            attrs["location"] = Point(lon, lat, srid=4326)
        if kept:
            attrs["photo"] = self.instance.photo
        if attrs.get("kind") == FieldProposal.Kind.NEW:
            errors = self._check_new(attrs)
        elif attrs.get("kind") == FieldProposal.Kind.EDIT:
            errors = self._check_edit(attrs)
        else:
            errors = self._check_existing(attrs)
        if (
            "location" in attrs
            and not attrs.get("reported_neighborhood")
            and neighborhood_at(attrs["location"]) is None
        ):
            errors["location"] = _("No barrio contains this location.")
        if kept:
            del attrs["photo"]
        if errors:
            raise serializers.ValidationError(errors)
        return attrs

    def update(self, instance, validated_data):
        """The author replaces what a pending proposal says: a value not sent is no
        longer proposed (the editor sends every change again). The photo stays unless a
        new one or ``remove_photo`` is sent."""
        for name in (*EDIT_FIELDS, "reported_neighborhood", "note"):
            field = instance._meta.get_field(name)
            blank = "" if field.empty_strings_allowed and not field.null else None
            setattr(instance, name, validated_data.get(name, blank))
        if "photo" in validated_data:
            instance.photo = validated_data["photo"]
        instance.save()
        return instance

    @staticmethod
    def _check_new(attrs):
        errors = {}
        if not attrs.get("species"):
            errors["species"] = _("Choose the species of the new tree.")
        if "location" not in attrs:
            errors["location"] = _("Mark where the new tree is.")
        attrs["record"] = None
        attrs.pop("removal_reason", None)
        return errors

    @staticmethod
    def _check_edit(attrs):
        """A record edit: the tree, and something to change, a photo or a note. The
        barrio is always taken from the point."""
        errors = {}
        attrs.pop("reported_neighborhood", None)
        record = attrs.get("record")
        if not record:
            errors["record"] = _("Choose the tree.")
        changes = [n for n in EDIT_FIELDS if attrs.get(n) not in (None, "")]
        if not (changes or attrs.get("photo") or attrs.get("note", "").strip()):
            errors["note"] = _("Change at least one value, add a photo or a comment.")
        return errors

    @staticmethod
    def _check_existing(attrs):
        """A tree moved or photographed (first version of the field editor). Barrio
        (taken from the point) and measurements are only asked for new trees."""
        errors = {}
        for name in (
            "reported_neighborhood",
            "species",
            "removal_reason",
            *(n for n in EDIT_FIELDS if n.endswith(("_m", "_cm"))),
        ):
            attrs.pop(name, None)
        if not attrs.get("record"):
            errors["record"] = _("Choose the tree.")
        if attrs.get("kind") == FieldProposal.Kind.RELOCATE:
            if "location" not in attrs:
                errors["location"] = _("Mark the new location of the tree.")
        else:
            attrs.pop("location", None)
            # A photo-only proposal is nothing without its photo.
            if not attrs.get("photo"):
                errors["photo"] = _("Take or choose a photo of the tree.")
        return errors


# Editable in the tray besides the photo and the note (new trees and record edits).
EDITABLE = (
    "species",
    "common_name",
    "planting_site",
    "total_height_m",
    "dbh_cm",
    "trunk_height_m",
    "crown_diameter_m",
    "removal_reason",
    "latitude",
    "longitude",
)


class ReviewSerializer(serializers.ModelSerializer):
    """A proposal in the review tray (every user's). Before approval the reviewer may
    add or change the photo, fix the point and edit the note; in a new tree or a record
    edit also the species, common name, planting site, measurements and removal.
    ``current`` is what the census says of the tree today (``services.current_values``)."""

    species = serializers.PrimaryKeyRelatedField(
        queryset=Species.objects.all(), required=False, allow_null=True
    )
    total_height_m, dbh_cm, trunk_height_m, crown_diameter_m = _measures().values()
    current = serializers.SerializerMethodField()
    latitude = serializers.FloatField(
        write_only=True, required=False, min_value=-90, max_value=90
    )
    longitude = serializers.FloatField(
        write_only=True, required=False, min_value=-180, max_value=180
    )
    lat = serializers.SerializerMethodField()
    lon = serializers.SerializerMethodField()
    tree_lat = serializers.SerializerMethodField()
    tree_lon = serializers.SerializerMethodField()
    kind_display = serializers.CharField(source="get_kind_display", read_only=True)
    status_display = serializers.CharField(source="get_status_display", read_only=True)
    species_name = serializers.SerializerMethodField()
    tree_name = serializers.SerializerMethodField()
    submitted_by = serializers.SerializerMethodField()
    reported_neighborhood = serializers.SerializerMethodField()
    hood_conflict = serializers.SerializerMethodField()

    class Meta:
        model = FieldProposal
        fields = [
            "id",
            "kind",
            "kind_display",
            "status",
            "status_display",
            "record",
            "tree_name",
            "species",
            "species_name",
            "common_name",
            "planting_site",
            "reported_neighborhood",
            "hood_conflict",
            "total_height_m",
            "dbh_cm",
            "trunk_height_m",
            "crown_diameter_m",
            "removal_reason",
            "current",
            "previous_values",
            "latitude",
            "longitude",
            "lat",
            "lon",
            "tree_lat",
            "tree_lon",
            "photo",
            "note",
            "error",
            "submitted_by",
            "created_at",
            "reviewed_at",
        ]
        read_only_fields = [f for f in fields if f not in (*EDITABLE, "photo", "note")]

    def get_current(self, obj):
        from .services import current_values

        return current_values(obj.record) if obj.record_id else None

    def get_lat(self, obj):
        return obj.location.y if obj.location else None

    def get_lon(self, obj):
        return obj.location.x if obj.location else None

    def _tree_point(self, obj):
        # Where the tree is now (before an approved relocation: where it was).
        if obj.previous_location:
            return obj.previous_location
        return obj.record.location if obj.record_id else None

    def get_tree_lat(self, obj):
        point = self._tree_point(obj)
        return point.y if point else None

    def get_tree_lon(self, obj):
        point = self._tree_point(obj)
        return point.x if point else None

    def get_species_name(self, obj):
        species = obj.species or (obj.record.species if obj.record_id else None)
        return species.scientific_name if species else None

    def get_tree_name(self, obj):
        if obj.common_name:
            return obj.common_name
        return obj.record.common_name if obj.record_id else ""

    def get_submitted_by(self, obj):
        user = obj.submitted_by
        return user.get_full_name() or user.get_username()

    def get_reported_neighborhood(self, obj):
        hood = obj.reported_neighborhood
        return hood.name if hood else None

    def get_hood_conflict(self, obj):
        from .services import neighborhood_conflict

        conflict = neighborhood_conflict(obj)
        return conflict.name if conflict else None

    def validate_photo(self, photo):
        if photo and photo.size > MAX_PHOTO_BYTES:
            raise serializers.ValidationError(_("The photo is larger than 15 MB."))
        return photo

    def validate(self, attrs):
        p = self.instance
        if p.kind in (FieldProposal.Kind.RELOCATE, FieldProposal.Kind.PHOTO):
            fixed = [
                n for n in EDITABLE if n in attrs and n not in ("latitude", "longitude")
            ]
            if fixed:
                raise serializers.ValidationError(
                    {fixed[0]: _("This kind of proposal does not change it.")}
                )
        if (
            p.kind == FieldProposal.Kind.NEW
            and "species" in attrs
            and not attrs["species"]
        ):
            raise serializers.ValidationError(
                {"species": _("Choose the species of the new tree.")}
            )
        if p.kind == FieldProposal.Kind.NEW and attrs.get("removal_reason"):
            raise serializers.ValidationError(
                {"removal_reason": _("A new tree cannot be removed.")}
            )
        lat, lon = attrs.pop("latitude", None), attrs.pop("longitude", None)
        if (lat is None) != (lon is None):
            raise serializers.ValidationError(_("Send both latitude and longitude."))
        if lat is not None:
            if p.kind == FieldProposal.Kind.PHOTO:
                raise serializers.ValidationError(
                    {"location": _("A photo proposal does not move the tree.")}
                )
            point = Point(lon, lat, srid=4326)
            if not p.reported_neighborhood_id and neighborhood_at(point) is None:
                raise serializers.ValidationError(
                    {"location": _("No barrio contains this location.")}
                )
            attrs["location"] = point
        if (
            "photo" in attrs
            and not attrs["photo"]
            and p.kind == FieldProposal.Kind.PHOTO
        ):
            raise serializers.ValidationError(
                {"photo": _("Take or choose a photo of the tree.")}
            )
        return attrs
