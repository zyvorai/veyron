// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

package veyron

import (
	"errors"
	"fmt"
)

// APIError is returned for every non-2xx answer. Use errors.Is with the sentinels below, or
// errors.As to read Status, Code, Message and RequestID.
type APIError struct {
	Status    int
	Code      string
	Message   string
	RequestID string
}

func (e *APIError) Error() string {
	return fmt.Sprintf("%s (HTTP %d, %s)", e.Message, e.Status, e.Code)
}

// Is matches the sentinel errors by HTTP status.
func (e *APIError) Is(target error) bool {
	switch target {
	case ErrUnauthorized:
		return e.Status == 401
	case ErrForbidden:
		return e.Status == 403
	case ErrNotFound:
		return e.Status == 404
	case ErrConflict:
		return e.Status == 409
	case ErrInvalid:
		return e.Status == 400 || e.Status == 422
	case ErrNotImplemented:
		return e.Status == 501
	case ErrServer:
		return e.Status >= 500 && e.Status != 501
	}
	return false
}

var (
	ErrUnauthorized   = errors.New("veyron: unauthorized")
	ErrForbidden      = errors.New("veyron: forbidden")
	ErrNotFound       = errors.New("veyron: not found")
	ErrConflict       = errors.New("veyron: conflict")
	ErrInvalid        = errors.New("veyron: invalid request")
	ErrNotImplemented = errors.New("veyron: not implemented by server")
	ErrServer         = errors.New("veyron: server error")
)

// TransportError means no HTTP response was obtained (refused, TLS, timeout).
type TransportError struct {
	Op  string
	Err error
}

func (e *TransportError) Error() string { return "veyron: " + e.Op + " failed: " + e.Err.Error() }
func (e *TransportError) Unwrap() error { return e.Err }
