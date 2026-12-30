from django.core.exceptions import ValidationError
from django.db import IntegrityError, transaction
from django.http import FileResponse, Http404
from django.utils.translation import gettext as _
from rest_framework import mixins, status, viewsets
from rest_framework.decorators import action
from rest_framework.parsers import FormParser, JSONParser, MultiPartParser
from rest_framework.permissions import AllowAny
from rest_framework.response import Response
from rest_framework.views import APIView

from apps.biodiversity.models import BiodiversityRecord
from apps.places.models import Neighborhood

from . import activity, services
from .models import FieldProposal, TreePhoto
from .permissions import (
    CanApproveFieldProposals,
    CanSubmitFieldProposals,
    FromComputer,
)
from .serializers import FieldProposalSerializer, ReviewSerializer

OPEN = (FieldProposal.Status.PENDING, FieldProposal.Status.FAILED)


class FieldProposalViewSet(
    mixins.CreateModelMixin,
    mixins.ListModelMixin,
    mixins.RetrieveModelMixin,
    mixins.UpdateModelMixin,
    mixins.DestroyModelMixin,
    viewsets.GenericViewSet,
):
    """Proposals from the field: send one (multipart, with the photo) and list your own
    (``?status=`` PE, AP, RJ, FA). While pending, the author may replace what it says
    (``PUT``, the same fields as sending; see ``FieldProposalSerializer.update``) or
    withdraw it (``DELETE``); once reviewed it is read-only. ``photo/`` serves its photo.

    Sending is idempotent: the phone generates ``client_id``; if a proposal with it exists
    (the first send got through but the answer was lost), it is returned with status 200
    instead of creating another one. Review and approval: ``ReviewViewSet``.
    """

    serializer_class = FieldProposalSerializer
    permission_classes = [CanSubmitFieldProposals]
    parser_classes = [MultiPartParser, FormParser]

    http_method_names = ["get", "post", "put", "delete", "head", "options"]

    def get_queryset(self):
        qs = FieldProposal.objects.filter(
            submitted_by=self.request.user
        ).select_related("species__genus", "record__species__genus")
        wanted = self.request.query_params.get("status")
        if self.action == "list" and wanted in FieldProposal.Status.values:
            qs = qs.filter(status=wanted)
        return qs

    def _pending_or_conflict(self):
        """The author's proposal, locked; a 409 response if it was reviewed already
        (the reviewer may be approving it right now)."""
        p = (
            self.get_queryset()
            .select_for_update(of=("self",))
            .get(pk=self.get_object().pk)
        )
        if p.status != FieldProposal.Status.PENDING:
            return p, Response(
                {"detail": _("It was already reviewed; it can no longer change.")},
                status=status.HTTP_409_CONFLICT,
            )
        return p, None

    def update(self, request, *args, **kwargs):
        with transaction.atomic():
            p, refused = self._pending_or_conflict()
            if refused:
                return refused
            serializer = self.get_serializer(p, data=request.data)
            serializer.is_valid(raise_exception=True)
            serializer.save()
        return Response(self.get_serializer(p).data)

    def destroy(self, request, *args, **kwargs):
        with transaction.atomic():
            p, refused = self._pending_or_conflict()
            if refused:
                return refused
            p.photo.delete(save=False)
            p.thumbnail.delete(save=False)
            p.delete()
        return Response(status=status.HTTP_204_NO_CONTENT)

    @action(detail=True, methods=["get"])
    def photo(self, request, pk=None):
        p = self.get_object()
        image = p.thumbnail if request.query_params.get("size") == "thumb" else None
        image = image or p.photo
        if not image:
            raise Http404
        return FileResponse(image.open("rb"))

    def create(self, request, *args, **kwargs):
        client_id = request.data.get("client_id")
        if client_id and (sent := self._already_sent(client_id)):
            return sent
        try:
            with transaction.atomic():
                return super().create(request, *args, **kwargs)
        except IntegrityError:
            # The same proposal arrived twice at once: the other request saved it.
            if client_id and (sent := self._already_sent(client_id)):
                return sent
            raise

    def _already_sent(self, client_id):
        try:
            existing = FieldProposal.objects.filter(client_id=client_id).first()
        except (ValueError, ValidationError):
            return None  # not a UUID: the serializer reports it
        if existing is None:
            return None
        if existing.submitted_by_id != self.request.user.id:
            return Response(
                {"client_id": ["Already used."]}, status=status.HTTP_400_BAD_REQUEST
            )
        return Response(self.get_serializer(existing).data, status=status.HTTP_200_OK)

    def perform_create(self, serializer):
        serializer.save(submitted_by=self.request.user)


class OpenProposalsView(APIView):
    """Where the field team has changes waiting for approval (everyone's), to mark those
    trees on the map: the proposed point of a new tree or a move, else the tree's."""

    permission_classes = [CanSubmitFieldProposals]

    def get(self, request):
        rows = []
        for p in FieldProposal.objects.filter(status__in=OPEN).select_related("record"):
            point = p.location or (p.record.location if p.record_id else None)
            if point is None:
                continue
            rows.append(
                {
                    "id": p.id,
                    "kind": p.kind,
                    "status": p.status,
                    "record": p.record_id,
                    "lat": point.y,
                    "lon": point.x,
                    "mine": p.submitted_by_id == request.user.id,
                }
            )
        return Response(rows)


class NeighborhoodChoicesView(APIView):
    """Every barrio with its comuna, for the new tree's barrio box (one request; the
    phone ranks them by similarity to what is typed)."""

    permission_classes = [CanSubmitFieldProposals]

    def get(self, request):
        rows = Neighborhood.objects.select_related("locality").order_by("name")
        return Response(
            [{"id": n.id, "name": n.name, "comuna": n.locality.name} for n in rows]
        )


class CurrentValuesView(APIView):
    """What the census says of an active tree today, to fill the record editor (each box
    shows the current value; only what the editor changes is sent)."""

    permission_classes = [CanSubmitFieldProposals]

    def get(self, request, record_id):
        record = (
            BiodiversityRecord.objects.select_related("species__genus", "neighborhood")
            .filter(pk=record_id)
            .first()
        )
        if record is None:
            raise Http404
        return Response(services.current_values(record))


class ReviewViewSet(viewsets.ReadOnlyModelViewSet):
    """The tray of field changes awaiting approval (Reports page, on the PC).

    ``?status=`` filters (default pending and failed; ``all`` for every one). A pending
    proposal may be edited (``POST edit/``, multipart: photo, point, note and, in new
    trees and record edits, the other values; see ``ReviewSerializer``) and then approved,
    which writes it to the census, or rejected. Approved and rejected ones are read-only.
    Photos are not public files: ``photo/`` serves them to the reviewer. Editing,
    approving and rejecting are refused to phones and tablets (``FromComputer``).
    """

    serializer_class = ReviewSerializer
    permission_classes = [CanApproveFieldProposals]
    parser_classes = [MultiPartParser, FormParser, JSONParser]

    def get_queryset(self):
        qs = FieldProposal.objects.select_related(
            "species__genus",
            "record__species__genus",
            "submitted_by",
            "reported_neighborhood",
        ).order_by("created_at", "id")
        if self.action != "list":
            return qs
        wanted = self.request.query_params.get("status", "open")
        if wanted == "open":
            return qs.filter(status__in=OPEN)
        if wanted == "all":
            return qs.order_by("-created_at", "-id")
        return qs.filter(status=wanted).order_by("-created_at", "-id")

    @action(
        detail=True,
        methods=["post"],
        permission_classes=[CanApproveFieldProposals, FromComputer],
    )
    def edit(self, request, pk=None):
        p = self.get_object()
        if p.status not in OPEN:
            return Response(
                {"detail": "Already reviewed."}, status=status.HTTP_409_CONFLICT
            )
        serializer = self.get_serializer(p, data=request.data, partial=True)
        serializer.is_valid(raise_exception=True)
        serializer.save()
        return Response(serializer.data)

    @action(detail=True, methods=["get"])
    def photo(self, request, pk=None):
        p = self.get_object()
        if not p.photo:
            raise Http404
        return FileResponse(p.photo.open("rb"))

    @action(
        detail=True,
        methods=["post"],
        permission_classes=[CanApproveFieldProposals, FromComputer],
    )
    def approve(self, request, pk=None):
        p = self.get_object()
        try:
            services.apply(p.pk, request.user)
        except Exception as exc:  # noqa: BLE001 - kept as FAILED, with the error
            p.refresh_from_db()
            data = self.get_serializer(p).data
            return Response(
                {**data, "detail": str(exc)}, status=status.HTTP_409_CONFLICT
            )
        p.refresh_from_db()
        return Response(self.get_serializer(p).data)

    @action(
        detail=True,
        methods=["post"],
        permission_classes=[CanApproveFieldProposals, FromComputer],
    )
    def reject(self, request, pk=None):
        p = self.get_object()
        if not services.reject(p.pk, request.user):
            return Response(
                {"detail": "Already reviewed."}, status=status.HTTP_409_CONFLICT
            )
        p.refresh_from_db()
        return Response(self.get_serializer(p).data)


class TreePhotoViewSet(viewsets.ReadOnlyModelViewSet):
    """Approved photos of a tree, for its sheet on the map (public: only photos whose
    proposal was approved exist here). ``?record=<id>`` lists them, newest first (``path`` of
    each image and ``thumb_path`` of its thumbnail, relative to the API host); ``{id}/image/``
    and ``{id}/thumbnail/`` serve the files (media files are not exposed by the public
    server)."""

    permission_classes = [AllowAny]
    pagination_class = None

    def get_queryset(self):
        qs = TreePhoto.objects.filter(
            record__status=BiodiversityRecord.Status.ACTIVE
        ).order_by("-created_at", "-id")
        record = self.request.query_params.get("record")
        if self.action == "list":
            if not (record and record.isdigit()):
                return qs.none()
            qs = qs.filter(record_id=int(record))
        return qs

    def list(self, request, *args, **kwargs):
        return Response(
            [
                {
                    "id": photo.id,
                    "path": f"{request.path}{photo.id}/image/",
                    "thumb_path": f"{request.path}{photo.id}/thumbnail/",
                    "created_at": photo.created_at,
                }
                for photo in self.get_queryset()
            ]
        )

    def retrieve(self, request, *args, **kwargs):
        raise Http404

    @staticmethod
    def _serve(file):
        if not file:
            raise Http404
        response = FileResponse(file.open("rb"))
        response["Cache-Control"] = "public, max-age=86400"
        return response

    @action(detail=True, methods=["get"])
    def image(self, request, pk=None):
        return self._serve(self.get_object().image)

    @action(detail=True, methods=["get"])
    def thumbnail(self, request, pk=None):
        # Photos approved before thumbnails existed fall back to the full image.
        photo = self.get_object()
        return self._serve(photo.thumbnail or photo.image)


class TeamActivityView(APIView):
    """The field team's work, for reviewers: proposals per week and per person
    (`?weeks=` 4 to 52, default 12)."""

    permission_classes = [CanApproveFieldProposals]

    def get(self, request):
        try:
            weeks = int(request.query_params.get("weeks", 12))
        except ValueError:
            weeks = 12
        return Response(activity.team_activity(min(max(weeks, 4), 52)))
