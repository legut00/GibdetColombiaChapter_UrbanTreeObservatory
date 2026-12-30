"""The "Técnicos de campo" group: may send field proposals, not approve them.

Add a technician's user to it in the admin. Approving stays with the superuser (or whoever
gets the ``approve_fieldproposal`` permission), from the admin on a PC.
"""

from django.contrib.auth.management import create_permissions
from django.db import migrations

GROUP = "Técnicos de campo"


def create_group(apps, schema_editor):
    # Permissions are normally created after all migrations; create them now.
    config = apps.get_app_config("fieldwork")
    config.models_module = True
    create_permissions(config, verbosity=0, apps=apps)
    config.models_module = None
    Group = apps.get_model("auth", "Group")
    Permission = apps.get_model("auth", "Permission")
    group, _ = Group.objects.get_or_create(name=GROUP)
    group.permissions.add(
        *Permission.objects.filter(
            content_type__app_label="fieldwork",
            codename__in=["add_fieldproposal", "view_fieldproposal"],
        )
    )


def remove_group(apps, schema_editor):
    apps.get_model("auth", "Group").objects.filter(name=GROUP).delete()


class Migration(migrations.Migration):
    dependencies = [
        ("fieldwork", "0001_initial"),
        ("auth", "0012_alter_user_first_name_max_length"),
    ]

    operations = [migrations.RunPython(create_group, remove_group)]
