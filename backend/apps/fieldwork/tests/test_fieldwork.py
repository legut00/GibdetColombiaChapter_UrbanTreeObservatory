"""Field editing: proposals from the phone stay pending until approved in the admin."""

import io
import uuid
from unittest import mock

import pytest
from django.contrib.auth.models import Permission
from django.contrib.gis.geos import MultiPolygon, Point, Polygon
from django.core.files.uploadedfile import SimpleUploadedFile
from django.urls import reverse
from PIL import Image

from apps.biodiversity.models import BiodiversityRecord
from apps.fieldwork import services
from apps.fieldwork.models import FieldProposal, TreePhoto

URL = "/api/v1/fieldwork/proposals/"
INSIDE = (-75.2, 4.43)  # lon, lat inside the test barrio
OUTSIDE = (-74.0, 4.0)


@pytest.fixture(autouse=True)
def media_root(tmp_path, settings):
    settings.MEDIA_ROOT = tmp_path


@pytest.fixture
def barrio(neighborhood):
    neighborhood.boundary = MultiPolygon(
        Polygon.from_bbox((-75.25, 4.40, -75.15, 4.46)), srid=4326
    )
    neighborhood.save()
    return neighborhood


@pytest.fixture
def tree(biodiversity_record, barrio):
    biodiversity_record.location = Point(-75.21, 4.42, srid=4326)
    biodiversity_record.neighborhood = barrio
    biodiversity_record.save()
    return biodiversity_record


def photo(name="arbol.jpg"):
    buf = io.BytesIO()
    Image.new("RGB", (8, 8), "green").save(buf, "JPEG")
    return SimpleUploadedFile(name, buf.getvalue(), content_type="image/jpeg")


def send(client, **data):
    data.setdefault("client_id", str(uuid.uuid4()))
    data.setdefault("photo", photo())
    return client.post(URL, data, format="multipart")


@pytest.mark.django_db
class TestSubmit:
    def test_requires_login_and_permission(self, api_client, staff_client, tree):
        assert send(api_client, kind="PH", record=tree.id).status_code == 401
        # Staff without the field permission: refused by the server too.
        assert send(staff_client, kind="PH", record=tree.id).status_code == 403

    def test_user_with_permission_may_send(self, staff_user, staff_client, tree):
        staff_user.user_permissions.add(
            Permission.objects.get(codename="add_fieldproposal")
        )
        assert send(staff_client, kind="PH", record=tree.id).status_code == 201

    def test_technicians_group_may_send_not_approve(
        self, staff_user, staff_client, tree
    ):
        from django.contrib.auth.models import Group

        staff_user.groups.add(Group.objects.get(name="Técnicos de campo"))
        assert send(staff_client, kind="PH", record=tree.id).status_code == 201
        assert not staff_user.has_perm("fieldwork.approve_fieldproposal")

    def test_me_tells_the_frontend(self, admin_client, staff_client):
        assert admin_client.get("/api/v1/auth/me/").data["can_edit_in_field"] is True
        assert staff_client.get("/api/v1/auth/me/").data["can_edit_in_field"] is False

    def test_new_tree_stays_pending(self, admin_client, barrio, species):
        before = BiodiversityRecord.all_objects.count()
        r = send(
            admin_client,
            kind="NW",
            species=species.id,
            latitude=INSIDE[1],
            longitude=INSIDE[0],
            planting_site="SW",
        )
        assert r.status_code == 201, r.data
        assert r.data["status"] == "PE"
        assert BiodiversityRecord.all_objects.count() == before
        assert TreePhoto.objects.count() == 0

    def test_relocate_keeps_tree_until_approved(self, admin_client, tree):
        r = send(
            admin_client,
            kind="RL",
            record=tree.id,
            latitude=INSIDE[1],
            longitude=INSIDE[0],
        )
        assert r.status_code == 201, r.data
        tree.refresh_from_db()
        assert (round(tree.location.x, 2), round(tree.location.y, 2)) == (-75.21, 4.42)

    def test_new_tree_with_reported_barrio_outside_every_barrio(
        self, admin_client, barrio, species
    ):
        r = send(
            admin_client,
            kind="NW",
            species=species.id,
            neighborhood=barrio.id,
            latitude=OUTSIDE[1],
            longitude=OUTSIDE[0],
            total_height_m=6.5,
            dbh_cm=22,
        )
        assert r.status_code == 201, r.data
        assert r.data["neighborhood"] == barrio.id and r.data["dbh_cm"] == 22

    def test_neighborhood_choices(self, admin_client, staff_client, barrio):
        url = "/api/v1/fieldwork/neighborhoods/"
        assert staff_client.get(url).status_code == 403
        rows = admin_client.get(url).data
        assert rows == [
            {"id": barrio.id, "name": barrio.name, "comuna": "Test Locality"}
        ]

    def test_resend_does_not_duplicate(self, admin_client, tree):
        cid = str(uuid.uuid4())
        first = send(admin_client, kind="PH", record=tree.id, client_id=cid)
        again = send(admin_client, kind="PH", record=tree.id, client_id=cid)
        assert (first.status_code, again.status_code) == (201, 200)
        assert again.data["id"] == first.data["id"]
        assert FieldProposal.objects.count() == 1

    @pytest.mark.parametrize(
        "data,field",
        [
            ({"kind": "NW", "latitude": INSIDE[1], "longitude": INSIDE[0]}, "species"),
            ({"kind": "RL"}, "record"),
            (
                {"kind": "NW", "latitude": OUTSIDE[1], "longitude": OUTSIDE[0]},
                "location",
            ),
        ],
    )
    def test_invalid(self, admin_client, barrio, species, data, field):
        if data["kind"] == "NW" and field != "species":
            data["species"] = species.id
        r = send(admin_client, **data)
        assert r.status_code == 400
        assert field in r.data

    def test_photo_is_required(self, admin_client, tree):
        r = admin_client.post(
            URL,
            {"kind": "PH", "record": tree.id, "client_id": str(uuid.uuid4())},
            format="multipart",
        )
        assert r.status_code == 400 and "photo" in r.data

    def test_photo_is_optional_to_move_a_tree(self, admin_client, admin_user, tree):
        r = admin_client.post(
            URL,
            {
                "kind": "RL",
                "record": tree.id,
                "client_id": str(uuid.uuid4()),
                "latitude": INSIDE[1],
                "longitude": INSIDE[0],
            },
            format="multipart",
        )
        assert r.status_code == 201, r.data
        services.apply(r.data["id"], admin_user)
        tree.refresh_from_db()
        assert tree.location.y == pytest.approx(r.data["lat"], abs=1e-7)
        assert TreePhoto.objects.count() == 0

    def test_lists_only_own(self, admin_client, staff_user, tree):
        send(admin_client, kind="PH", record=tree.id)
        FieldProposal.objects.create(
            kind="PH", record=tree, photo="x.jpg", submitted_by=staff_user
        )
        assert admin_client.get(URL).data["count"] == 1


def proposal(user, **kw):
    kw.setdefault("photo", "field/x.jpg")
    return FieldProposal.objects.create(submitted_by=user, **kw)


@pytest.mark.django_db
class TestApply:
    def test_new_tree(self, admin_user, barrio, species, tree):
        p = proposal(
            admin_user, kind="NW", species=species, location=Point(*INSIDE, srid=4326)
        )
        services.apply(p.pk, admin_user)
        p.refresh_from_db()
        assert p.status == FieldProposal.Status.APPLIED
        new = p.record
        assert new.species == species and new.neighborhood == barrio
        assert new.id > tree.id  # a fresh id, after the census codes
        assert TreePhoto.objects.get(record=new).image.name == "field/x.jpg"

    def test_new_tree_reported_barrio_height_and_dbh(
        self, admin_user, barrio, species, locality
    ):
        from apps.places.factories import NeighborhoodFactory
        from apps.reports.models import Measurement

        other = NeighborhoodFactory(name="Otro", locality=locality)
        p = proposal(
            admin_user,
            kind="NW",
            species=species,
            location=Point(*INSIDE, srid=4326),
            reported_neighborhood=other,
            total_height_m=7.0,
            dbh_cm=30.0,
        )
        assert services.neighborhood_conflict(p) == barrio
        services.apply(p.pk, admin_user)
        p.refresh_from_db()
        assert p.record.neighborhood == other  # the reported one wins; review shows it
        got = dict(
            Measurement.objects.filter(biodiversity_record=p.record).values_list(
                "attribute", "value"
            )
        )
        assert got == {"HT": 7.0, "DBH": 30.0}

    def test_export_for_base_csvs(self, admin_user, barrio, species, tree):
        import csv as csvmod
        import zipfile

        from apps.fieldwork.export import build_zip

        new = proposal(
            admin_user,
            kind="NW",
            species=species,
            location=Point(*INSIDE, srid=4326),
            total_height_m=5.0,
        )
        moved = proposal(
            admin_user, kind="RL", record=tree, location=Point(*INSIDE, srid=4326)
        )
        pending = proposal(admin_user, kind="PH", record=tree)
        for p in (new, moved):
            services.apply(p.pk, admin_user)
        new.refresh_from_db()
        data, n = build_zip(FieldProposal.objects.all())
        assert n == 2  # the pending one is left out
        z = zipfile.ZipFile(io.BytesIO(data))

        def read(name):
            return list(csvmod.DictReader(io.StringIO(z.read(name).decode())))

        trees = read("biodiversity.csv")
        assert {int(t["code_record"]) for t in trees} == {tree.id, new.record_id}
        assert read("measurements.csv")[0]["measurement_name"] == "HT"
        changes = read("cambios.csv")
        assert {c["kind"] for c in changes} == {"NW", "RL"}
        assert pending.pk not in {int(c["proposal_id"]) for c in changes}

    def test_approving_twice_creates_one_tree(self, admin_user, barrio, species):
        p = proposal(
            admin_user, kind="NW", species=species, location=Point(*INSIDE, srid=4326)
        )
        before = BiodiversityRecord.all_objects.count()
        services.apply(p.pk, admin_user)
        services.apply(p.pk, admin_user)
        assert BiodiversityRecord.all_objects.count() == before + 1
        assert TreePhoto.objects.count() == 1

    def test_failure_keeps_proposal_and_retry_works(self, admin_user, barrio, species):
        p = proposal(
            admin_user, kind="NW", species=species, location=Point(*INSIDE, srid=4326)
        )
        before = BiodiversityRecord.all_objects.count()
        with mock.patch.object(
            TreePhoto.objects, "get_or_create", side_effect=RuntimeError("disk full")
        ):
            with pytest.raises(RuntimeError):
                services.apply(p.pk, admin_user)
        p.refresh_from_db()
        assert p.status == FieldProposal.Status.FAILED and "disk full" in p.error
        assert p.record_id is None
        assert BiodiversityRecord.all_objects.count() == before  # rolled back
        services.apply(p.pk, admin_user)
        p.refresh_from_db()
        assert p.status == FieldProposal.Status.APPLIED and p.error == ""
        assert BiodiversityRecord.all_objects.count() == before + 1

    def test_relocate_keeps_id_and_previous_location(self, admin_user, tree, barrio):
        p = proposal(
            admin_user,
            kind="RL",
            record=tree,
            location=Point(*INSIDE, srid=4326),
            planting_site="ME",
        )
        services.apply(p.pk, admin_user)
        tree.refresh_from_db()
        p.refresh_from_db()
        assert (tree.location.x, tree.location.y) == INSIDE
        assert tree.planting_site == "ME"
        assert (round(p.previous_location.x, 2), round(p.previous_location.y, 2)) == (
            -75.21,
            4.42,
        )
        assert BiodiversityRecord.all_objects.filter(pk=tree.pk).count() == 1

    def test_removed_tree_fails(self, admin_user, tree):
        p = proposal(admin_user, kind="PH", record=tree)
        BiodiversityRecord.all_objects.filter(pk=tree.pk).update(status="RE")
        with pytest.raises(services.ProposalError):
            services.apply(p.pk, admin_user)
        p.refresh_from_db()
        assert p.status == FieldProposal.Status.FAILED

    def test_rejected_is_not_applied(self, admin_user, tree):
        p = proposal(admin_user, kind="PH", record=tree)
        assert services.reject(p.pk, admin_user) == 1
        with pytest.raises(services.ProposalError):
            services.apply(p.pk, admin_user)
        p.refresh_from_db()
        assert p.status == FieldProposal.Status.REJECTED
        assert TreePhoto.objects.count() == 0


@pytest.mark.django_db
@pytest.fixture
def admin_ui(settings):
    # Render the admin without the collected static files' manifest.
    settings.STORAGES = {
        **settings.STORAGES,
        "staticfiles": {
            "BACKEND": "django.contrib.staticfiles.storage.StaticFilesStorage"
        },
    }


@pytest.mark.django_db
def test_admin_approve_action(admin_user, client, barrio, species, admin_ui):
    p = proposal(
        admin_user, kind="NW", species=species, location=Point(*INSIDE, srid=4326)
    )
    client.force_login(admin_user)
    url = reverse("admin:fieldwork_fieldproposal_changelist")
    r = client.post(url, {"action": "approve", "_selected_action": [p.pk]}, follow=True)
    assert r.status_code == 200
    p.refresh_from_db()
    assert p.status == FieldProposal.Status.APPLIED


@pytest.mark.django_db
def test_point_outside_every_barrio_is_no_conflict(
    admin_user, barrio, species, locality
):
    from apps.places.factories import NeighborhoodFactory

    NeighborhoodFactory(name="Desconocido", locality=locality, boundary=None)
    p = proposal(
        admin_user,
        kind="NW",
        species=species,
        location=Point(*OUTSIDE, srid=4326),
        reported_neighborhood=barrio,
    )
    assert services.neighborhood_conflict(p) is None
    assert services.neighborhood_at(p.location).name == "Desconocido"


def _change_data(p, **extra):
    data = {
        "kind": p.kind,
        "record": p.record_id or "",
        "note": p.note,
        "species": p.species_id or "",
        "common_name": p.common_name,
        "planting_site": p.planting_site,
        "reported_neighborhood": p.reported_neighborhood_id or "",
        "total_height_m": "",
        "dbh_cm": "",
        "location": p.location.ewkt if p.location else "",
    }
    return {**data, **extra}


@pytest.mark.django_db
class TestAdminTray:
    def test_opens_on_pending(self, admin_user, client, tree, admin_ui):
        pending = proposal(admin_user, kind="PH", record=tree)
        proposal(admin_user, kind="PH", record=tree, status="RJ")
        client.force_login(admin_user)
        url = reverse("admin:fieldwork_fieldproposal_changelist")
        assert [o.pk for o in client.get(url).context["cl"].result_list] == [pending.pk]
        assert client.get(url, {"status": "all"}).context["cl"].result_count == 2

    def test_add_photo_later_then_save_and_approve(
        self, admin_user, client, tree, admin_ui
    ):
        p = proposal(
            admin_user,
            kind="RL",
            record=tree,
            photo="",
            location=Point(*INSIDE, srid=4326),
        )
        client.force_login(admin_user)
        url = reverse("admin:fieldwork_fieldproposal_change", args=[p.pk])
        assert b"_approve" in client.get(url).content
        r = client.post(url, _change_data(p, photo=photo(), _approve="1"))
        assert r.status_code == 302, (
            getattr(r, "context", None) and r.context["adminform"].form.errors
        )
        p.refresh_from_db()
        assert p.status == FieldProposal.Status.APPLIED
        assert TreePhoto.objects.get(record=tree).image.name == p.photo.name

    def test_photo_only_needs_its_photo(self, admin_user, client, tree, admin_ui):
        p = proposal(admin_user, kind="PH", record=tree)
        client.force_login(admin_user)
        url = reverse("admin:fieldwork_fieldproposal_change", args=[p.pk])
        r = client.post(url, _change_data(p, **{"photo-clear": "on"}))
        assert r.status_code == 200
        assert "photo" in r.context["adminform"].form.errors

    def test_applied_is_read_only(self, admin_user, client, tree, admin_ui):
        p = proposal(admin_user, kind="PH", record=tree, status="AP")
        client.force_login(admin_user)
        url = reverse("admin:fieldwork_fieldproposal_change", args=[p.pk])
        assert b"_approve" not in client.get(url).content
        client.post(url, _change_data(p, note="changed"))
        p.refresh_from_db()
        assert p.note == ""


REVIEW = "/api/v1/fieldwork/review/"


@pytest.mark.django_db
class TestReviewApi:
    def test_only_approvers(self, api_client, staff_client, admin_client):
        assert api_client.get(REVIEW).status_code == 401
        assert staff_client.get(REVIEW).status_code == 403
        assert admin_client.get(REVIEW).status_code == 200

    def test_lists_open_from_every_user(
        self, admin_client, admin_user, staff_user, tree
    ):
        a = proposal(
            staff_user,
            kind="RL",
            record=tree,
            photo="",
            location=Point(*INSIDE, srid=4326),
        )
        proposal(admin_user, kind="PH", record=tree, status="AP")
        rows = admin_client.get(REVIEW).data["results"]
        assert [r["id"] for r in rows] == [a.id]
        assert rows[0]["tree_lat"] == pytest.approx(tree.location.y)
        assert rows[0]["lat"] == pytest.approx(INSIDE[1])
        assert admin_client.get(REVIEW, {"status": "all"}).data["count"] == 2

    def test_add_photo_move_point_then_approve(self, admin_client, admin_user, tree):
        p = proposal(
            admin_user,
            kind="RL",
            record=tree,
            photo="",
            location=Point(*INSIDE, srid=4326),
        )
        r = admin_client.post(
            f"{REVIEW}{p.id}/edit/",
            {
                "photo": photo(),
                "note": "revisado",
                "latitude": INSIDE[1] + 0.0001,
                "longitude": INSIDE[0],
            },
            format="multipart",
        )
        assert r.status_code == 200, r.data
        assert admin_client.get(f"{REVIEW}{p.id}/photo/").status_code == 200
        r = admin_client.post(f"{REVIEW}{p.id}/approve/")
        assert r.status_code == 200 and r.data["status"] == "AP"
        tree.refresh_from_db()
        assert tree.location.y == pytest.approx(INSIDE[1] + 0.0001)
        assert TreePhoto.objects.filter(record=tree).count() == 1
        # Reviewed: read-only.
        assert (
            admin_client.post(f"{REVIEW}{p.id}/edit/", {"note": "x"}).status_code == 409
        )
        assert admin_client.post(f"{REVIEW}{p.id}/reject/").status_code == 409

    def test_point_outside_every_barrio_is_refused(
        self, admin_client, admin_user, tree
    ):
        p = proposal(
            admin_user,
            kind="RL",
            record=tree,
            photo="",
            location=Point(*INSIDE, srid=4326),
        )
        r = admin_client.post(
            f"{REVIEW}{p.id}/edit/", {"latitude": OUTSIDE[1], "longitude": OUTSIDE[0]}
        )
        assert r.status_code == 400 and "location" in r.data

    def test_reject(self, admin_client, admin_user, tree):
        p = proposal(admin_user, kind="PH", record=tree)
        assert admin_client.post(f"{REVIEW}{p.id}/reject/").data["status"] == "RJ"
        assert TreePhoto.objects.count() == 0

    def test_failed_approval_is_reported(self, admin_client, admin_user, tree):
        p = proposal(admin_user, kind="PH", record=tree)
        with mock.patch.object(
            services, "_write", side_effect=RuntimeError("disk full")
        ):
            r = admin_client.post(f"{REVIEW}{p.id}/approve/")
        assert r.status_code == 409 and r.data["status"] == "FA"
        assert "disk full" in r.data["detail"]


PHOTOS = "/api/v1/fieldwork/tree-photos/"


@pytest.mark.django_db
class TestTreePhotos:
    def test_public_list_and_image(self, api_client, admin_user, tree, settings):
        p = proposal(admin_user, kind="PH", record=tree, photo=photo())
        services.apply(p.pk, admin_user)
        rows = api_client.get(PHOTOS, {"record": tree.id}).data
        assert len(rows) == 1
        assert rows[0]["path"] == f"{PHOTOS}{rows[0]['id']}/image/"
        r = api_client.get(rows[0]["path"])
        assert r.status_code == 200 and b"".join(r.streaming_content)[:2] == b"\xff\xd8"

    def test_pending_photos_are_not_listed(self, api_client, admin_user, tree):
        proposal(admin_user, kind="PH", record=tree, photo=photo())
        assert api_client.get(PHOTOS, {"record": tree.id}).data == []
        assert api_client.get(PHOTOS).data == []


ANDROID = "Mozilla/5.0 (Linux; Android 14; SM-A356E) AppleWebKit/537.36 Chrome/131.0 Mobile Safari/537.36"
DESKTOP = (
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0 Safari/537.36"
)


@pytest.mark.django_db
class TestReviewOnlyFromComputer:
    def test_phone_may_look_but_not_act(self, admin_client, admin_user, tree):
        p = proposal(admin_user, kind="PH", record=tree)
        phone = {"HTTP_USER_AGENT": ANDROID}
        assert admin_client.get(REVIEW, **phone).status_code == 200
        for action in ("edit", "approve", "reject"):
            r = admin_client.post(f"{REVIEW}{p.id}/{action}/", {"note": "x"}, **phone)
            assert r.status_code == 403, action
        p.refresh_from_db()
        assert p.status == FieldProposal.Status.PENDING and p.note == ""

    def test_computer_may_approve(self, admin_client, admin_user, tree):
        p = proposal(admin_user, kind="PH", record=tree)
        r = admin_client.post(f"{REVIEW}{p.id}/approve/", HTTP_USER_AGENT=DESKTOP)
        assert r.status_code == 200 and r.data["status"] == "AP"


def phone_photo(size=(4000, 3000), orientation=6, fmt="JPEG", mode="RGB"):
    """A phone-like photo: large, lying on its side (EXIF orientation), with GPS."""
    img = Image.new(mode, size, (30, 120, 40, 255) if mode == "RGBA" else "green")
    exif = Image.Exif()
    exif[0x0112] = orientation  # Orientation: rotate 90° to show upright
    exif[0x010F] = "PhoneMaker"  # Make
    exif[0x8825] = {1: "N", 2: (4.0, 26.0, 1.5), 3: "W", 4: (75.0, 13.0, 2.0)}  # GPS
    buf = io.BytesIO()
    img.save(buf, fmt, exif=exif) if fmt == "JPEG" else img.save(buf, fmt)
    ext = "jpg" if fmt == "JPEG" else fmt.lower()
    return SimpleUploadedFile(f"IMG_0001.{ext}", buf.getvalue(), f"image/{ext}")


def stored(field):
    field.open("rb")
    try:
        img = Image.open(io.BytesIO(field.read()))
        img.load()
        return img
    finally:
        field.close()


@pytest.mark.django_db
class TestPhotoReduction:
    def test_phone_photo_is_reduced_upright_and_without_metadata(
        self, admin_client, tree
    ):
        original = phone_photo()
        r = send(admin_client, kind="PH", record=tree.id, photo=original)
        assert r.status_code == 201, r.data
        p = FieldProposal.objects.get()
        full, thumb = stored(p.photo), stored(p.thumbnail)
        # Upright (the 4000×3000 landscape was a portrait on its side), long side 1600.
        assert (full.format, full.size) == ("JPEG", (1200, 1600))
        assert thumb.size == (300, 400)
        assert p.photo.name.endswith(".jpg") and p.thumbnail.name.endswith("_t.jpg")
        assert p.photo.size < original.size
        # No metadata left: neither the GPS position nor the phone model.
        assert dict(full.getexif()) == {} and dict(thumb.getexif()) == {}

    def test_transparent_png_becomes_a_jpeg(self, admin_client, tree):
        png = phone_photo(size=(900, 600), fmt="PNG", mode="RGBA")
        assert (
            send(admin_client, kind="PH", record=tree.id, photo=png).status_code == 201
        )
        full = stored(FieldProposal.objects.get().photo)
        assert (full.format, full.mode, full.size) == ("JPEG", "RGB", (900, 600))

    def test_small_photo_is_not_enlarged(self, admin_client, tree):
        assert send(admin_client, kind="PH", record=tree.id).status_code == 201
        assert stored(FieldProposal.objects.get().photo).size == (8, 8)

    def test_status_changes_do_not_touch_the_photo(self, admin_client, tree):
        send(admin_client, kind="PH", record=tree.id, photo=phone_photo())
        p = FieldProposal.objects.get()
        name, thumb = p.photo.name, p.thumbnail.name
        p.note = "x"
        p.save()
        p.refresh_from_db()
        assert (p.photo.name, p.thumbnail.name) == (name, thumb)

    def test_approved_photo_has_a_public_thumbnail(
        self, admin_client, api_client, admin_user, tree
    ):
        send(admin_client, kind="PH", record=tree.id, photo=phone_photo())
        p = FieldProposal.objects.get()
        services.apply(p.pk, admin_user)
        photo_row = TreePhoto.objects.get()
        assert photo_row.image.name == p.photo.name
        assert photo_row.thumbnail.name == p.thumbnail.name
        row = api_client.get(PHOTOS, {"record": tree.id}).data[0]
        assert row["thumb_path"] == f"{PHOTOS}{row['id']}/thumbnail/"
        r = api_client.get(row["thumb_path"])
        img = Image.open(io.BytesIO(b"".join(r.streaming_content)))
        assert r.status_code == 200 and max(img.size) == 400

    def test_photo_replaced_in_the_tray_gets_a_new_thumbnail(self, admin_client, tree):
        send(admin_client, kind="PH", record=tree.id, photo=phone_photo())
        p = FieldProposal.objects.get()
        old_thumb = p.thumbnail.name
        r = admin_client.post(
            f"{REVIEW}{p.id}/edit/",
            {"photo": phone_photo(size=(2000, 1000), orientation=1)},
            format="multipart",
        )
        assert r.status_code == 200, r.data
        p.refresh_from_db()
        assert p.thumbnail.name != old_thumb
        assert stored(p.photo).size == (1600, 800)
        assert stored(p.thumbnail).size == (400, 200)


@pytest.mark.django_db
class TestShrinkCommand:
    def legacy(self, admin_user, tree):
        """An approved photo stored at full size, as before reduction existed."""
        from django.core.files.storage import default_storage

        name = default_storage.save(
            "field/2026/12/foto.jpg", phone_photo(size=(4000, 3000), orientation=1)
        )
        p = proposal(admin_user, kind="PH", record=tree, photo=name)
        services.apply(p.pk, admin_user)
        return p, name, default_storage

    def test_dry_run_changes_nothing(self, admin_user, tree):
        from django.core.management import call_command

        p, name, _ = self.legacy(admin_user, tree)
        out = io.StringIO()
        call_command("shrink_field_photos", stdout=out)
        p.refresh_from_db()
        assert p.photo.name == name and not p.thumbnail
        assert "--apply" in out.getvalue()

    def test_apply_reduces_and_keeps_the_original(self, admin_user, tree):
        from django.core.management import call_command

        p, name, storage = self.legacy(admin_user, tree)
        call_command("shrink_field_photos", "--apply", stdout=io.StringIO())
        p.refresh_from_db()
        tp = TreePhoto.objects.get()
        assert p.photo.name != name and p.thumbnail
        assert (tp.image.name, tp.thumbnail.name) == (p.photo.name, p.thumbnail.name)
        assert stored(p.photo).size == (1600, 1200)
        assert storage.exists(name)
        # Already reduced: a second run has nothing to do.
        out = io.StringIO()
        call_command("shrink_field_photos", "--apply", stdout=out)
        assert "0.0 MB -> 0.0 MB" in out.getvalue()

    def test_delete_originals(self, admin_user, tree):
        from django.core.management import call_command

        p, name, storage = self.legacy(admin_user, tree)
        call_command(
            "shrink_field_photos", "--apply", "--delete-originals", stdout=io.StringIO()
        )
        assert not storage.exists(name)


CURRENT = "/api/v1/fieldwork/current/"


@pytest.mark.django_db
class TestRecordEdit:
    """The record editor: modules of taxonomy, state, measurements, geography and
    comments, sent as one proposal (kind ED) and applied on approval."""

    @pytest.fixture
    def other_species(self, genus, functional_group):
        from apps.taxonomy.factories import SpeciesFactory

        return SpeciesFactory(
            genus=genus, name="otra", functional_group=functional_group
        )

    @pytest.fixture
    def measured(self, tree):
        from apps.reports.models import Measurement

        Measurement.objects.create(
            biodiversity_record=tree, attribute="DBH", value=0.3, unit="m"
        )
        Measurement.objects.create(
            biodiversity_record=tree, attribute="HT", value=9.0, unit="m"
        )
        return tree

    def test_current_values_for_the_editor(self, admin_client, api_client, measured):
        assert api_client.get(f"{CURRENT}{measured.id}/").status_code == 401
        v = admin_client.get(f"{CURRENT}{measured.id}/").data
        assert v["dbh_cm"] == 30.0  # stored in metres, shown in the box's unit
        assert v["total_height_m"] == 9.0 and v["crown_diameter_m"] is None
        assert v["common_name"] == "Test Tree" and v["status"] == "AC"
        assert admin_client.get(f"{CURRENT}999999/").status_code == 404

    def test_needs_something_to_change(self, admin_client, tree):
        r = send(admin_client, kind="ED", record=tree.id, photo="")
        assert r.status_code == 400 and "note" in r.data
        r = send(admin_client, kind="ED", record=tree.id, photo="", note="poda")
        assert r.status_code == 201, r.data

    def test_edit_stays_pending_then_applies(
        self, admin_client, admin_user, measured, other_species, barrio
    ):
        from apps.reports.models import Measurement

        r = send(
            admin_client,
            kind="ED",
            record=measured.id,
            species=other_species.id,
            common_name="Ocobo",
            planting_site="SW",
            dbh_cm="35.5",
            crown_diameter_m="6",
            latitude=INSIDE[1],
            longitude=INSIDE[0],
            note="medido con cinta",
        )
        assert r.status_code == 201, r.data
        measured.refresh_from_db()
        assert measured.species_id != other_species.id  # nothing until approved
        p = FieldProposal.objects.get(pk=r.data["id"])
        services.apply(p.pk, admin_user)
        p.refresh_from_db()
        measured.refresh_from_db()
        assert p.status == "AP"
        assert measured.species_id == other_species.id
        assert measured.common_name == "Ocobo" and measured.planting_site == "SW"
        assert measured.location.y == pytest.approx(INSIDE[1])
        assert p.previous_values["species"]  # the scientific name it had
        assert p.previous_values["dbh_cm"] == 30.0
        assert p.previous_location is not None
        # Measurements keep their history: the new ones are the latest.
        assert Measurement.objects.filter(biodiversity_record=measured).count() == 4
        v = services.current_values(measured)
        assert v["dbh_cm"] == 35.5 and v["crown_diameter_m"] == 6.0
        assert TreePhoto.objects.filter(record=measured).count() == 1

    def test_tree_that_no_longer_exists(self, admin_client, admin_user, tree):
        r = send(
            admin_client,
            kind="ED",
            record=tree.id,
            removal_reason="FE",
            note="talado por obra",
        )
        assert r.status_code == 201, r.data
        services.apply(r.data["id"], admin_user)
        tree = BiodiversityRecord.all_objects.get(pk=tree.pk)
        assert tree.status == BiodiversityRecord.Status.REMOVED
        assert tree.removal_reason == "FE" and tree.removal_note == "talado por obra"
        assert tree.removed_on is not None
        assert not BiodiversityRecord.objects.filter(pk=tree.pk).exists()

    def test_reviewer_corrects_before_approving(
        self, admin_client, admin_user, tree, other_species
    ):
        p = proposal(
            admin_user, kind="ED", record=tree, photo="", dbh_cm=300.0, note="x"
        )
        row = admin_client.get(f"{REVIEW}{p.id}/").data
        assert row["current"]["common_name"] == "Test Tree"
        r = admin_client.post(
            f"{REVIEW}{p.id}/edit/",
            {"dbh_cm": "30", "species": other_species.id, "common_name": "Gualanday"},
            format="multipart",
        )
        assert r.status_code == 200, r.data
        assert admin_client.post(f"{REVIEW}{p.id}/approve/").status_code == 200
        tree.refresh_from_db()
        assert tree.species_id == other_species.id
        assert services.current_values(tree)["dbh_cm"] == 30.0

    def test_old_kinds_keep_their_limits_in_the_tray(
        self, admin_client, admin_user, tree
    ):
        p = proposal(admin_user, kind="PH", record=tree)
        r = admin_client.post(f"{REVIEW}{p.id}/edit/", {"dbh_cm": "30"})
        assert r.status_code == 400 and "dbh_cm" in r.data

    def test_removed_tree_cannot_be_edited_again(self, admin_user, tree):
        tree.status = BiodiversityRecord.Status.REMOVED
        tree.save()
        p = proposal(admin_user, kind="ED", record=tree, photo="", note="x")
        with pytest.raises(services.ProposalError):
            services.apply(p.pk, admin_user)


@pytest.mark.django_db
class TestTeamActivity:
    ACTIVITY = "/api/v1/fieldwork/activity/"

    def test_only_reviewers(self, api_client, staff_client):
        assert api_client.get(self.ACTIVITY).status_code == 401
        assert staff_client.get(self.ACTIVITY).status_code == 403

    def test_weeks_and_members(self, admin_client, admin_user, staff_user, tree):
        from django.contrib.auth.models import Group

        Group.objects.get(name="Técnicos de campo").user_set.add(staff_user)
        for status in ("PE", "AP", "AP"):
            FieldProposal.objects.create(
                kind="PH",
                record=tree,
                status=status,
                submitted_by=admin_user,
                client_id=uuid.uuid4(),
            )
        old = FieldProposal.objects.create(
            kind="PH",
            record=tree,
            status="RJ",
            submitted_by=admin_user,
            client_id=uuid.uuid4(),
        )
        FieldProposal.objects.filter(pk=old.pk).update(
            created_at=old.created_at - __import__("datetime").timedelta(weeks=30)
        )

        data = admin_client.get(self.ACTIVITY, {"weeks": 8}).data
        assert len(data["weeks"]) == 8
        assert data["weeks"][-1]["total"] == 3
        assert data["weeks"][-1]["AP"] == 2
        assert sum(w["total"] for w in data["weeks"]) == 3
        assert data["totals"] == {
            "sent": 3,
            "approved": 2,
            "pending_now": 1,
            "trees": 1,
            "active_members": 1,
        }
        first, second = data["members"]
        assert first["username"] == admin_user.username
        assert (first["total"], first["in_period"], first["AP"], first["RJ"]) == (
            4,
            3,
            2,
            1,
        )
        # A technician who has not sent anything yet is listed too.
        assert second["username"] == staff_user.username
        assert second["total"] == 0 and second["last_sent"] is None


@pytest.mark.django_db
class TestAuthorChangesPending:
    """The author changes or withdraws a proposal until it is reviewed; the team sees
    every pending one on the map."""

    def edit(self, client, tree, **data):
        r = send(client, kind="ED", record=tree.id, dbh_cm=40, note="caído", **data)
        assert r.status_code == 201, r.data
        return r.data["id"]

    def test_open_points_for_the_team(self, admin_client, staff_client, tree):
        pid = self.edit(admin_client, tree)
        assert staff_client.get("/api/v1/fieldwork/open/").status_code == 403
        rows = admin_client.get("/api/v1/fieldwork/open/").data
        assert rows == [
            {
                "id": pid,
                "kind": "ED",
                "status": "PE",
                "record": tree.id,
                "lat": pytest.approx(4.42),
                "lon": pytest.approx(-75.21),
                "mine": True,
            }
        ]
        FieldProposal.objects.filter(pk=pid).update(status="AP")
        assert admin_client.get("/api/v1/fieldwork/open/").data == []

    def test_replace_then_withdraw(self, admin_client, tree):
        pid = self.edit(admin_client, tree)
        r = admin_client.put(
            f"{URL}{pid}/",
            {"total_height_m": "12", "note": "", "kind": "NW", "client_id": "x"},
            format="multipart",
        )
        assert r.status_code == 200, r.data
        p = FieldProposal.objects.get(pk=pid)
        # Replaced: the diameter is no longer proposed; kind and tree stay.
        assert (p.kind, p.record_id, p.dbh_cm, p.total_height_m, p.note) == (
            "ED",
            tree.id,
            None,
            12,
            "",
        )
        assert p.photo  # kept
        assert admin_client.get(f"{URL}{pid}/photo/").status_code == 200

        r = admin_client.put(
            f"{URL}{pid}/", {"remove_photo": "true"}, format="multipart"
        )
        assert r.status_code == 400  # nothing left to propose
        assert "note" in r.data

        assert admin_client.delete(f"{URL}{pid}/").status_code == 204
        assert not FieldProposal.objects.filter(pk=pid).exists()

    def test_not_after_review_nor_by_others(self, admin_client, staff_client, tree):
        pid = self.edit(admin_client, tree)
        FieldProposal.objects.filter(pk=pid).update(status="RJ")
        assert admin_client.delete(f"{URL}{pid}/").status_code == 409
        r = admin_client.put(f"{URL}{pid}/", {"note": "otra"}, format="multipart")
        assert r.status_code == 409
        staff_client.handler._force_user.user_permissions.add(
            Permission.objects.get(codename="add_fieldproposal")
        )
        FieldProposal.objects.filter(pk=pid).update(status="PE")
        assert staff_client.delete(f"{URL}{pid}/").status_code == 404

    def test_list_own_by_status(self, admin_client, tree):
        a = self.edit(admin_client, tree)
        self.edit(admin_client, tree)
        FieldProposal.objects.filter(pk=a).update(status="AP")
        assert len(admin_client.get(URL, {"status": "PE"}).data["results"]) == 1
        assert len(admin_client.get(URL).data["results"]) == 2
