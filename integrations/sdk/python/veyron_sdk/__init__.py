# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Python SDK for the Veyron REST API (client generated from integrations/spec)."""
from ._models import (
    CreateSnapshotRequest,
    CreateSnapshotResult,
    CreateVmRequest,
    Message,
    RestoreSnapshotRequest,
    SnapshotRecord,
    VmInfo,
)
from .client import Client
from .errors import (
    APIError,
    AuthenticationError,
    ConflictError,
    NotFoundError,
    NotImplementedByServer,
    PermissionDeniedError,
    ServerError,
    TransportError,
    ValidationError,
    VeyronError,
)

__version__ = "0.1.0"
__all__ = [
    "Client", "VeyronError", "APIError", "TransportError", "AuthenticationError", "PermissionDeniedError",
    "NotFoundError", "ConflictError", "ValidationError", "ServerError", "NotImplementedByServer",
    "VmInfo", "CreateVmRequest", "SnapshotRecord", "CreateSnapshotRequest", "CreateSnapshotResult",
    "RestoreSnapshotRequest", "Message",
]
