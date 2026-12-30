import pytest
from django.core.management import CommandError, call_command

from apps.biodiversity.factories import BiodiversityRecordFactory
from apps.reports.models import Measurement

HEADER = "id,ht_2025,ht_new,origin_2025,rule"


def height(tree, value):
    return Measurement.all_objects.create(
        biodiversity_record=tree, attribute="HT", value=value, unit="m", method="OE"
    )


def write(tmp_path, *lines):
    path = tmp_path / "fixes.csv"
    path.write_text("\n".join([HEADER, *lines]), encoding="utf-8")
    return path


@pytest.mark.django_db
def test_corrects_once_and_dry_run_writes_nothing(tmp_path):
    tree = BiodiversityRecordFactory()
    m = height(tree, 2.8)
    path = write(tmp_path, f"{tree.id},2.8,10.0,unaligned_chm,raw")

    call_command("fix_census_heights", file=path, dry_run=True)
    m.refresh_from_db()
    assert m.value == 2.8

    call_command("fix_census_heights", file=path)
    call_command("fix_census_heights", file=path)  # already corrected: no change
    m.refresh_from_db()
    assert m.value == 10.0


@pytest.mark.django_db
def test_unexpected_value_stops_everything(tmp_path):
    a, b = BiodiversityRecordFactory(), BiodiversityRecordFactory()
    ma = height(a, 2.8)
    height(b, 7.0)
    path = write(
        tmp_path,
        f"{a.id},2.8,10.0,unaligned_chm,raw",
        f"{b.id},5.0,1.7,unaligned_chm,raw/10",
    )
    with pytest.raises(CommandError) as error:
        call_command("fix_census_heights", file=path)
    assert "expected 5.0" in str(error.value)
    ma.refresh_from_db()
    assert ma.value == 2.8
