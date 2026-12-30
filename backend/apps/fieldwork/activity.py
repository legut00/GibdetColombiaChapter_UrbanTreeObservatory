"""How much the field team works: proposals sent per week and per person, with what
became of them (pending, approved, rejected, failed). Built only from the census
database; it says nothing of the public's visits (those are in the server's access log,
see deploy/stats.sh)."""

from datetime import datetime, time, timedelta

from django.contrib.auth import get_user_model
from django.db.models import Count, F, Max, Q
from django.db.models.functions import TruncWeek
from django.utils import timezone

from .models import FieldProposal

STATUSES = [s.value for s in FieldProposal.Status]
KINDS = [k.value for k in FieldProposal.Kind]


def _by_status(relation="pk"):
    """One count per status, of the proposals themselves or of a user's."""
    prefix = "" if relation == "pk" else f"{relation}__"
    return {
        s: Count(relation, filter=Q(**{f"{prefix}status": s}), distinct=True)
        for s in STATUSES
    }


def team_activity(weeks=12):
    """Weekly counts for the last `weeks` weeks (Monday to Sunday, Bogotá time, the
    current one included, empty weeks too) and one row per member: everyone who may send
    proposals, and anyone who sent one."""
    today = timezone.localdate()
    first = today - timedelta(days=today.weekday() + 7 * (weeks - 1))
    since = timezone.make_aware(datetime.combine(first, time.min))
    recent = FieldProposal.objects.filter(created_at__gte=since)

    counted = {
        timezone.localdate(row["week"]): row
        for row in recent.annotate(week=TruncWeek("created_at"))
        .values("week")
        .annotate(total=Count("pk"), **_by_status())
    }
    series = []
    for n in range(weeks):
        day = first + timedelta(weeks=n)
        row = counted.get(day, {})
        series.append(
            {
                "week": day.isoformat(),
                "total": row.get("total", 0),
                **{s: row.get(s, 0) for s in STATUSES},
            }
        )

    User = get_user_model()
    senders = set(
        User.objects.with_perm(
            "fieldwork.add_fieldproposal",
            backend="django.contrib.auth.backends.ModelBackend",
        ).values_list("pk", flat=True)
    ) | set(FieldProposal.objects.values_list("submitted_by", flat=True))
    in_period = Q(field_proposals__created_at__gte=since)
    users = (
        User.objects.filter(pk__in=senders - {None})
        .annotate(
            total=Count("field_proposals", distinct=True),
            in_period=Count("field_proposals", filter=in_period, distinct=True),
            last_sent=Max("field_proposals__created_at"),
            **_by_status("field_proposals"),
            reviewed=Count("reviewed_field_proposals", distinct=True),
        )
        .order_by("-in_period", F("last_sent").desc(nulls_last=True), "username")
    )
    members = [
        {
            "username": u.username,
            "name": u.get_full_name(),
            "active": u.is_active,
            "last_login": u.last_login,
            "last_sent": u.last_sent,
            "total": u.total,
            "in_period": u.in_period,
            "reviewed": u.reviewed,
            **{s: getattr(u, s) for s in STATUSES},
        }
        for u in users
    ]

    by_kind = dict.fromkeys(KINDS, 0)
    for row in recent.values("kind").annotate(n=Count("pk")):
        by_kind[row["kind"]] = row["n"]
    approved = recent.filter(status=FieldProposal.Status.APPLIED)
    return {
        "since": first.isoformat(),
        "weeks": series,
        "members": members,
        "by_kind": by_kind,
        "totals": {
            "sent": recent.count(),
            "approved": approved.count(),
            "pending_now": FieldProposal.objects.filter(
                status=FieldProposal.Status.PENDING
            ).count(),
            # Approving a new tree links the proposal to the record it created.
            "trees": approved.exclude(record=None).values("record").distinct().count(),
            "active_members": sum(1 for m in members if m["in_period"]),
        },
    }
