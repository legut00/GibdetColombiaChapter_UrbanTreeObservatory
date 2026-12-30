from rest_framework.permissions import BasePermission


class CanSubmitFieldProposals(BasePermission):
    """Checked on the server for every request: the user must have the
    ``fieldwork.add_fieldproposal`` permission (a superuser has every permission)."""

    def has_permission(self, request, view):
        user = request.user
        return bool(
            user
            and user.is_authenticated
            and user.has_perm("fieldwork.add_fieldproposal")
        )


class CanApproveFieldProposals(BasePermission):
    """The review tray: only who may approve (``fieldwork.approve_fieldproposal``)."""

    def has_permission(self, request, view):
        user = request.user
        return bool(
            user
            and user.is_authenticated
            and user.has_perm("fieldwork.approve_fieldproposal")
        )


# Phones and tablets, as their browsers announce themselves (User-Agent).
MOBILE_MARKERS = ("mobi", "android", "iphone", "ipad", "ipod", "windows phone")


def is_mobile(request):
    agent = request.headers.get("User-Agent", "").lower()
    return any(marker in agent for marker in MOBILE_MARKERS)


class FromComputer(BasePermission):
    """Approving, rejecting and editing proposals is done from a computer (decision of
    the project). Best effort only: the server sees the browser's User-Agent, which a
    phone in "desktop site" mode (or any client) can change; the real guarantee is the
    approve permission, given only to the administrator."""

    message = "Approving, rejecting and editing proposals is only done from a computer."

    def has_permission(self, request, view):
        return not is_mobile(request)
