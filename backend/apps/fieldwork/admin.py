from django import forms
from django.contrib import admin, messages
from django.contrib.gis.admin import GISModelAdmin
from django.http import HttpResponse, HttpResponseRedirect
from django.urls import reverse
from django.utils import timezone
from django.utils.html import format_html
from django.utils.translation import gettext_lazy as _

from . import services
from .export import build_zip
from .models import FieldProposal, TreePhoto


def _thumbnail(image, size=120):
    if not image:
        return "-"
    return format_html(
        '<a href="{0}" target="_blank"><img src="{0}" style="max-height:{1}px;'
        'max-width:{1}px;border-radius:4px"></a>',
        image.url,
        size,
    )


OPEN = (FieldProposal.Status.PENDING, FieldProposal.Status.FAILED)


class StatusFilter(admin.SimpleListFilter):
    """Status, opening on the tray of pending changes ("all" shows every proposal)."""

    title = _("status")
    parameter_name = "status"
    ALL = "all"

    def lookups(self, request, model_admin):
        return [*FieldProposal.Status.choices, (self.ALL, _("All"))]

    def current(self):
        return self.value() or FieldProposal.Status.PENDING

    def queryset(self, request, queryset):
        if self.current() == self.ALL:
            return queryset
        return queryset.filter(status=self.current())

    def choices(self, changelist):
        for value, label in self.lookup_choices:
            yield {
                "selected": self.current() == str(value),
                "query_string": changelist.get_query_string(
                    {self.parameter_name: value}
                ),
                "display": label,
            }


class FieldProposalForm(forms.ModelForm):
    """Editing a proposal before approval (adding the photo later, fixing the point or
    the species) keeps what each kind needs."""

    class Meta:
        model = FieldProposal
        fields = "__all__"

    def clean(self):
        data = super().clean()
        kind = data.get("kind")
        if kind == FieldProposal.Kind.NEW:
            if not data.get("species"):
                self.add_error("species", _("Choose the species of the new tree."))
            if not data.get("location"):
                self.add_error("location", _("Mark where the new tree is."))
        else:
            if not data.get("record"):
                self.add_error("record", _("Choose the tree."))
            if kind == FieldProposal.Kind.RELOCATE and not data.get("location"):
                self.add_error("location", _("Mark the new location of the tree."))
            if kind == FieldProposal.Kind.PHOTO and not data.get("photo"):
                self.add_error("photo", _("Take or choose a photo of the tree."))
        return data


@admin.register(FieldProposal)
class FieldProposalAdmin(GISModelAdmin):
    """The tray of changes awaiting approval. A pending (or failed) proposal can be
    edited from the PC, e.g. to add the photo later, and then approved; approving writes
    it to the census (``services.apply``). A failed approval keeps the proposal, with the
    error, and can be approved again without creating the tree twice. Applied and
    rejected proposals are read-only."""

    form = FieldProposalForm
    change_form_template = "admin/fieldwork/fieldproposal/change_form.html"

    list_display = (
        "id",
        "thumbnail",
        "kind",
        "status",
        "record_link",
        "species",
        "submitted_by",
        "created_at",
        "hood_check",
        "short_error",
    )
    list_filter = (StatusFilter, "kind", "submitted_by")
    search_fields = ("id", "record__id", "note", "common_name", "species__name")
    actions = ["approve", "reject", "export_csv"]
    raw_id_fields = ("record", "species", "reported_neighborhood")
    readonly_fields = (
        "client_id",
        "photo_preview",
        "status",
        "submitted_by",
        "reviewed_by",
        "reviewed_at",
        "previous_location",
        "previous_values",
        "hood_check",
        "error",
        "created_at",
        "updated_at",
    )
    fieldsets = (
        (
            None,
            {"fields": ("kind", "status", "record", "photo_preview", "photo", "note")},
        ),
        (
            _("New tree or record edit"),
            {
                "fields": (
                    "species",
                    "common_name",
                    "planting_site",
                    "reported_neighborhood",
                    "hood_check",
                    "total_height_m",
                    "dbh_cm",
                    "trunk_height_m",
                    "crown_diameter_m",
                    "removal_reason",
                    "previous_values",
                )
            },
        ),
        (_("Location"), {"fields": ("location", "previous_location")}),
        (
            _("Review"),
            {
                "fields": (
                    "submitted_by",
                    "created_at",
                    "reviewed_by",
                    "reviewed_at",
                    "error",
                    "client_id",
                    "updated_at",
                )
            },
        ),
    )

    def get_queryset(self, request):
        return (
            super()
            .get_queryset(request)
            .select_related(
                "species__genus", "submitted_by", "record", "reported_neighborhood"
            )
        )

    def has_add_permission(self, request):
        return False  # proposals come from the field page

    def has_change_permission(self, request, obj=None):
        if obj is not None and obj.status not in OPEN:
            return False  # already in the census, or rejected: read-only
        return super().has_change_permission(request, obj)

    def change_view(self, request, object_id, form_url="", extra_context=None):
        obj = self.get_object(request, object_id)
        extra_context = {
            **(extra_context or {}),
            "can_approve": obj is not None
            and obj.status in OPEN
            and self.has_approve_permission(request),
        }
        return super().change_view(request, object_id, form_url, extra_context)

    def response_change(self, request, obj):
        """The "Save and approve" button: the edits are saved first, then applied."""
        if "_approve" not in request.POST or not self.has_approve_permission(request):
            return super().response_change(request, obj)
        try:
            services.apply(obj.pk, request.user)
        except Exception as exc:  # noqa: BLE001 - reported, proposal kept
            self.message_user(
                request,
                _("Not applied, kept for a new attempt: %(e)s")
                % {"e": f"#{obj.pk}: {exc}"},
                messages.ERROR,
            )
            return HttpResponseRedirect(request.path)
        self.message_user(
            request,
            _("%(n)d proposals applied to the census.") % {"n": 1},
            messages.SUCCESS,
        )
        return HttpResponseRedirect(reverse("admin:fieldwork_fieldproposal_changelist"))

    def has_approve_permission(self, request):
        return request.user.has_perm("fieldwork.approve_fieldproposal")

    @admin.display(description=_("photo"))
    def thumbnail(self, obj):
        return _thumbnail(obj.photo, 60)

    @admin.display(description=_("photo"))
    def photo_preview(self, obj):
        return _thumbnail(obj.photo, 360)

    @admin.display(description=_("tree"), ordering="record")
    def record_link(self, obj):
        if not obj.record_id:
            return "-"
        url = obj.record.get_admin_url()
        return format_html('<a href="{}">#{}</a>', url, obj.record_id)

    @admin.display(description=_("barrio check"))
    def hood_check(self, obj):
        """A new tree whose reported barrio is not the one that contains its point."""
        conflict = services.neighborhood_conflict(obj)
        if conflict is None:
            return "-" if not obj.reported_neighborhood_id else _("matches the point")
        return format_html(
            '<b style="color:#B91C1C">{}</b>',
            _("Reported %(r)s, the point is in %(p)s")
            % {"r": obj.reported_neighborhood.name, "p": conflict.name},
        )

    @admin.display(description=_("last error"))
    def short_error(self, obj):
        return (obj.error[:80] + "…") if len(obj.error) > 80 else obj.error

    @admin.action(
        description=_("Approve and apply to the census"), permissions=["approve"]
    )
    def approve(self, request, queryset):
        done, failed = 0, []
        for pk in queryset.values_list("pk", flat=True):
            try:
                services.apply(pk, request.user)
                done += 1
            except Exception as exc:  # noqa: BLE001 - reported, proposal kept
                failed.append(f"#{pk}: {exc}")
        if done:
            self.message_user(
                request,
                _("%(n)d proposals applied to the census.") % {"n": done},
                messages.SUCCESS,
            )
        for line in failed:
            self.message_user(
                request,
                _("Not applied, kept for a new attempt: %(e)s") % {"e": line},
                messages.ERROR,
            )

    @admin.action(description=_("Export approved edits for the base CSVs"))
    def export_csv(self, request, queryset):
        data, n = build_zip(queryset)
        if not n:
            self.message_user(
                request,
                _("None of the selected proposals is applied."),
                messages.WARNING,
            )
            return None
        response = HttpResponse(data, content_type="application/zip")
        name = f"ediciones_campo_{timezone.localdate():%Y-%m-%d}.zip"
        response["Content-Disposition"] = f'attachment; filename="{name}"'
        return response

    @admin.action(description=_("Reject"), permissions=["approve"])
    def reject(self, request, queryset):
        n = sum(
            services.reject(pk, request.user)
            for pk in queryset.values_list("pk", flat=True)
        )
        self.message_user(request, _("%(n)d proposals rejected.") % {"n": n})


@admin.register(TreePhoto)
class TreePhotoAdmin(admin.ModelAdmin):
    list_display = ("id", "thumbnail", "record", "taken_by", "created_at")
    search_fields = ("record__id",)
    raw_id_fields = ("record", "proposal")
    readonly_fields = ("created_at", "updated_at")

    @admin.display(description=_("photo"))
    def thumbnail(self, obj):
        return _thumbnail(obj.image, 60)
