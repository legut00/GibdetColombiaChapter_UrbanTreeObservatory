"""Reduce the field photos stored before reduction existed (see images.py).

Without --apply it only reports. With --apply each photo without a thumbnail is
replaced by its reduced version (proposal and tree photo point to the new files). The
originals stay in storage unless --delete-originals is given (archive them first if
they matter).
"""

from django.core.management.base import BaseCommand
from django.db import transaction

from apps.fieldwork.images import shrink
from apps.fieldwork.models import FieldProposal, TreePhoto


class Command(BaseCommand):
    help = "Reduce field photos stored at full size and create their thumbnails."

    def add_arguments(self, parser):
        parser.add_argument("--apply", action="store_true", help="Write the changes.")
        parser.add_argument(
            "--delete-originals",
            action="store_true",
            help="Delete each original file after its reduced copy is saved.",
        )

    def handle(self, *args, apply, delete_originals, **options):
        pending = FieldProposal.objects.exclude(photo="").filter(thumbnail="")
        before = after = 0
        for p in pending.order_by("pk"):
            old = p.photo.name
            size = p.photo.size if p.photo.storage.exists(old) else None
            if size is None:
                self.stderr.write(f"#{p.pk}: missing file {old}, skipped")
                continue
            if not apply:
                self.stdout.write(f"#{p.pk}: {old} ({size / 1e6:.1f} MB)")
                before += size
                continue
            full, thumb = shrink(p.photo.open("rb"))
            p.photo.close()
            with transaction.atomic():
                p.photo.save(full.name, full, save=False)
                p.thumbnail.save(thumb.name, thumb, save=False)
                FieldProposal.objects.filter(pk=p.pk).update(
                    photo=p.photo.name, thumbnail=p.thumbnail.name
                )
                TreePhoto.objects.filter(image=old).update(
                    image=p.photo.name, thumbnail=p.thumbnail.name
                )
            before += size
            after += p.photo.size
            self.stdout.write(
                f"#{p.pk}: {old} ({size / 1e6:.1f} MB) -> {p.photo.name}"
                f" ({p.photo.size / 1e6:.2f} MB)"
            )
            still_used = (
                FieldProposal.objects.filter(photo=old).exists()
                or TreePhoto.objects.filter(image=old).exists()
            )
            if delete_originals and not still_used:
                p.photo.storage.delete(old)
        if apply:
            self.stdout.write(
                f"Done: {before / 1e6:.1f} MB -> {after / 1e6:.1f} MB"
                + ("" if delete_originals else " (originals kept)")
            )
        else:
            self.stdout.write(
                f"{before / 1e6:.1f} MB to reduce. Run again with --apply to do it."
            )
