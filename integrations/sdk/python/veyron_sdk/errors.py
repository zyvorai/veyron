# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Typed errors raised by the Veyron SDK."""
from typing import Optional


class VeyronError(Exception):
    """Base class for every error this package raises."""


class TransportError(VeyronError):
    """The request never produced an HTTP response (refused, TLS, timeout)."""


class APIError(VeyronError):
    """The server answered with a non-2xx status."""

    def __init__(self, status: int, code: str, message: str, request_id: Optional[str] = None):
        super().__init__("%s (HTTP %d, %s)" % (message, status, code))
        self.status = status
        self.code = code
        self.message = message
        self.request_id = request_id


class AuthenticationError(APIError):
    """401: missing, invalid or revoked token."""


class PermissionDeniedError(APIError):
    """403: the token's role is too low for this route."""


class NotFoundError(APIError):
    """404."""


class ConflictError(APIError):
    """409: for example outside a maintenance window or a stale plan."""


class ValidationError(APIError):
    """400 or 422: the server refused the request body or parameters."""


class ServerError(APIError):
    """5xx."""


class NotImplementedByServer(APIError):
    """501: the route exists but the feature is deliberately not built."""


def error_for(status: int, code: str, message: str, request_id: Optional[str]) -> APIError:
    cls = {
        401: AuthenticationError,
        403: PermissionDeniedError,
        404: NotFoundError,
        409: ConflictError,
        400: ValidationError,
        422: ValidationError,
        501: NotImplementedByServer,
    }.get(status)
    if cls is None:
        cls = ServerError if status >= 500 else APIError
    return cls(status, code, message, request_id)
