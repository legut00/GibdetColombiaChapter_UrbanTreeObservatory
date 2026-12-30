from django.urls import include, path
from rest_framework.routers import DefaultRouter

from .views import (
    CurrentValuesView,
    FieldProposalViewSet,
    NeighborhoodChoicesView,
    OpenProposalsView,
    ReviewViewSet,
    TeamActivityView,
    TreePhotoViewSet,
)

app_name = "fieldwork"

router = DefaultRouter()
router.register(r"proposals", FieldProposalViewSet, basename="proposal")
router.register(r"review", ReviewViewSet, basename="review")
router.register(r"tree-photos", TreePhotoViewSet, basename="tree-photo")

urlpatterns = [
    path(
        "current/<int:record_id>/", CurrentValuesView.as_view(), name="current-values"
    ),
    path("activity/", TeamActivityView.as_view(), name="team-activity"),
    path("open/", OpenProposalsView.as_view(), name="open-proposals"),
    path("neighborhoods/", NeighborhoodChoicesView.as_view(), name="neighborhoods"),
    path("", include(router.urls)),
]
