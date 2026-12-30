"""Functional-group traits and membership as published by Núñez-Florez et al. (2019).

The first import stored, for the carbon, shade and canopy traits of groups 1-10, the
maximum and the median of Appendix B as if they were the minimum and the maximum; it
left groups 11-18 (Appendix C) without values; and, since a species could hold a
single group, the 26 species that the article places in both classifications kept only
their park group (group 9 ended up empty). This migration writes the ranges (minimum,
maximum) of Appendices B and C, adds the biodiversity-conservation and pubescence
traits of groups 11-18, and gives every species its street group (1-10) and its park
group (11-18). Species ids are the census taxonomy ids (``taxonomy.csv``); the
membership comes from ``data/csv/traits.csv`` (Appendix A).
"""

from django.db import migrations

# (min, max) per group and trait, from Appendix B (groups 1-10) and C (groups 11-18).
# HX maximum total height (m), SH shade index, CS carbon sequestration index,
# CY maximum canopy diameter (m), BC biodiversity conservation index, PB pubescence.
RANGES = {
    1: {"HX": (7, 9), "SH": (44.44, 66.67), "CS": (45.45, 100), "CY": (3, 10)},
    2: {"HX": (10, 11), "SH": (22.22, 77.4), "CS": (27.27, 100), "CY": (5, 11)},
    3: {"HX": (2.5, 4.5), "SH": (33.33, 66.67), "CS": (45.45, 100), "CY": (2, 7)},
    4: {"HX": (12, 13), "SH": (33.33, 77.4), "CS": (27.27, 100), "CY": (6, 12)},
    5: {"HX": (5, 6), "SH": (66.67, 66.67), "CS": (45.45, 100), "CY": (4, 9)},
    6: {"HX": (14, 15), "SH": (22.22, 77.4), "CS": (27.27, 100), "CY": (5, 15)},
    7: {"HX": (5, 6.5), "SH": (22.22, 52.83), "CS": (27.27, 100), "CY": (3, 7.5)},
    8: {"HX": (18, 20), "SH": (22.22, 62.39), "CS": (27.27, 100), "CY": (6, 23)},
    9: {"HX": (16, 17), "SH": (77.4, 77.4), "CS": (63.64, 63.64), "CY": (17, 18)},
    10: {"HX": (7, 9), "SH": (33.33, 52.83), "CS": (27.27, 63.64), "CY": (4, 7)},
    11: {"BC": (12.03, 29.42), "SH": (17.61, 57.44), "CS": (45.45, 100), "CY": (9, 35), "PB": (0, 0)},
    12: {"BC": (12.03, 88.39), "SH": (17.61, 86.17), "CS": (27.27, 100), "CY": (9, 20), "PB": (1, 5)},
    13: {"BC": (51.65, 61.12), "SH": (51.6, 62.39), "CS": (27.27, 100), "CY": (9, 25), "PB": (0, 0)},
    14: {"BC": (51.65, 61.12), "SH": (51.6, 66.67), "CS": (63.64, 63.64), "CY": (10, 23), "PB": (3, 3)},
    15: {"BC": (31.49, 44.45), "SH": (22.22, 86.17), "CS": (45.45, 100), "CY": (10, 25), "PB": (0, 0)},
    16: {"BC": (55.06, 55.06), "SH": (66.67, 77.4), "CS": (63.64, 100), "CY": (9, 18), "PB": (2, 2)},
    17: {"BC": (88.39, 100), "SH": (77.4, 77.4), "CS": (63.64, 81.82), "CY": (10, 15), "PB": (0, 0)},
    18: {"BC": (68.31, 77.79), "SH": (77.4, 100), "CS": (45.45, 81.82), "CY": (10, 30), "PB": (0, 0)},
}

# Species id -> street group (1-10) and park group (11-18).
STREET = {
    3: 1, 13: 6, 22: 1, 26: 1, 28: 7, 33: 8, 36: 8, 39: 10, 40: 6, 41: 8, 48: 7, 50: 7,
    52: 2, 54: 3, 55: 7, 64: 4, 66: 7, 68: 3, 69: 5, 70: 4, 71: 2, 72: 5, 76: 6,
    79: 10, 82: 2, 84: 4, 85: 2, 87: 8, 98: 5, 100: 5, 106: 6, 108: 5, 109: 1, 111: 5,
    118: 7, 123: 8, 124: 5, 125: 7, 132: 10, 136: 7, 139: 6, 142: 7, 143: 3, 145: 10,
    149: 3, 150: 3, 151: 7, 153: 2, 155: 8, 159: 4, 164: 3, 165: 3, 169: 5, 171: 5,
    172: 1, 174: 7, 176: 7, 184: 6, 192: 3, 214: 3, 221: 9, 222: 9, 223: 6, 224: 6,
    225: 3, 232: 3, 233: 3, 237: 2, 241: 6, 244: 2, 246: 4, 255: 3, 258: 3, 269: 3,
    277: 1, 278: 7, 279: 2, 280: 4, 283: 6, 285: 7, 297: 6, 303: 8, 305: 6, 306: 8,
    309: 8, 316: 10, 322: 2, 325: 7, 329: 10, 330: 3, 332: 1, 336: 1, 337: 6, 339: 2,
    340: 3, 342: 8, 346: 6, 348: 7, 360: 3, 361: 8, 364: 2, 365: 3, 369: 4, 374: 1,
    377: 6, 386: 8, 391: 2, 394: 2, 400: 3, 401: 7, 404: 10, 409: 8, 410: 1, 411: 10,
    412: 2, 414: 3, 420: 8, 424: 10, 425: 7, 431: 6, 433: 6, 434: 10, 436: 4, 437: 1,
}

PARK = {
    17: 11, 23: 13, 33: 11, 40: 18, 44: 13, 57: 18, 58: 11, 61: 11, 64: 13, 76: 12,
    87: 12, 91: 12, 92: 12, 93: 12, 94: 11, 106: 12, 123: 11, 128: 11, 139: 14,
    140: 12, 155: 11, 156: 11, 160: 11, 161: 11, 167: 15, 178: 18, 179: 12, 183: 11,
    186: 18, 187: 13, 188: 11, 203: 18, 209: 12, 219: 15, 220: 15, 221: 16, 222: 16,
    223: 16, 224: 16, 226: 11, 246: 12, 259: 17, 260: 17, 265: 11, 266: 15, 283: 17,
    289: 12, 292: 16, 295: 18, 303: 13, 305: 17, 306: 14, 314: 15, 315: 18, 320: 15,
    342: 14, 346: 14, 355: 15, 358: 13, 361: 11, 369: 15, 375: 12, 377: 14, 386: 12,
    393: 15, 395: 13, 398: 11, 407: 15, 409: 15, 420: 15,
}


def forwards(apps, schema_editor):
    Trait = apps.get_model("taxonomy", "Trait")
    TraitValue = apps.get_model("taxonomy", "TraitValue")
    FunctionalGroup = apps.get_model("taxonomy", "FunctionalGroup")
    Species = apps.get_model("taxonomy", "Species")

    groups = {g.group_id: g for g in FunctionalGroup.objects.all()}
    if not groups:
        return  # empty database (tests, fresh install): import_initial_data loads them
    for gid in RANGES:
        if gid not in groups:
            groups[gid] = FunctionalGroup.objects.create(group_id=gid)

    traits = {}
    for gid, values in RANGES.items():
        TraitValue.objects.filter(functional_group=groups[gid]).exclude(
            trait__type__in=values
        ).delete()
        for ty, (lo, hi) in values.items():
            if ty not in traits:
                traits[ty] = Trait.objects.get_or_create(type=ty)[0]
            TraitValue.objects.update_or_create(
                trait=traits[ty],
                functional_group=groups[gid],
                defaults={"min_value": lo, "max_value": hi},
            )

    for sp in Species.objects.filter(pk__in=set(STREET) | set(PARK)):
        sp.functional_group = groups[STREET[sp.pk]] if sp.pk in STREET else None
        sp.park_functional_group = groups[PARK[sp.pk]] if sp.pk in PARK else None
        sp.save(update_fields=["functional_group", "park_functional_group"])


class Migration(migrations.Migration):
    dependencies = [
        ("taxonomy", "0006_species_park_functional_group"),
    ]

    operations = [
        migrations.RunPython(forwards, migrations.RunPython.noop),
    ]
