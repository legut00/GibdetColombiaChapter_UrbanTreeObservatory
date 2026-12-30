"""Torres (2025) heights were taken with a laser rangefinder (Nikon Forestry Pro).

The method "laser hypsometer" (LH) was used only by those heights: it becomes "laser
rangefinder (Nikon Forestry Pro)" (LR), and the study's methods text says so too.
"""

from django.db import migrations, models

OLD_TEXT = "alturas con hipsómetro láser (Nikon Forestry Pro)"
NEW_TEXT = "alturas con telémetro láser (Nikon Forestry Pro)"


def forward(apps, schema_editor):
    Measurement = apps.get_model("reports", "Measurement")
    Study = apps.get_model("reports", "Study")
    Measurement.objects.filter(method="LH").update(method="LR")
    for study in Study.objects.filter(methods__contains=OLD_TEXT):
        study.methods = study.methods.replace(OLD_TEXT, NEW_TEXT)
        study.save(update_fields=["methods"])


def backward(apps, schema_editor):
    Measurement = apps.get_model("reports", "Measurement")
    Study = apps.get_model("reports", "Study")
    Measurement.objects.filter(method="LR").update(method="LH")
    for study in Study.objects.filter(methods__contains=NEW_TEXT):
        study.methods = study.methods.replace(NEW_TEXT, OLD_TEXT)
        study.save(update_fields=["methods"])


class Migration(migrations.Migration):
    dependencies = [
        ("reports", "0011_ecosystem_service"),
    ]

    operations = [
        migrations.AlterField(
            model_name="measurement",
            name="method",
            field=models.CharField(
                choices=[
                    ("OE", "optical estimation"),
                    ("VE", "volume equation"),
                    ("DT", "diameter tape"),
                    ("WD", "wood density database"),
                    ("MT", "measuring tape"),
                    ("LR", "laser rangefinder (Nikon Forestry Pro)"),
                    ("AT", "acoustic tomography"),
                    ("SW", "stress wave timer"),
                    ("IB", "increment borer core"),
                    ("NR", "not reported"),
                ],
                default="NR",
                max_length=2,
                verbose_name="measurement method",
            ),
        ),
        migrations.RunPython(forward, backward),
    ]
