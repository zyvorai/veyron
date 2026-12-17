# -*- coding: utf-8 -*-
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
from __future__ import absolute_import, division, print_function

__metaclass__ = type


class ModuleDocFragment(object):
    DOCUMENTATION = r"""
options:
  url:
    description:
      - Base URL of the Veyron API, for example V(https://veyron.example.com).
      - Falls back to the E(VEYRON_URL) environment variable.
    type: str
    required: true
  token:
    description:
      - Bearer token. Falls back to the E(VEYRON_TOKEN) environment variable.
      - Never logged, and never part of a result or an error message.
    type: str
  validate_certs:
    description:
      - Verify the server certificate.
    type: bool
    default: true
  ca_path:
    description:
      - PEM file with the CA certificate(s) to trust instead of the system store.
      - Falls back to the E(VEYRON_CA_BUNDLE) environment variable.
    type: path
  timeout:
    description:
      - Seconds to wait for each API call.
    type: int
    default: 30
notes:
  - Tested against a fake API, not verified against a live Veyron.
"""
