package provider

import (
	"testing"
	"time"
)

func TestParseQuantity(t *testing.T) {
	for in, want := range map[string]int64{
		"4Gi": 4 << 30, "4096Mi": 4 << 30, "4 GiB": 4 << 30, "1G": 1e9, "512": 512, "1Ti": 1 << 40, "2k": 2000,
	} {
		got, ok := parseQuantity(in)
		if !ok || got != want {
			t.Errorf("%q: got %d ok=%v want %d", in, got, ok, want)
		}
	}
	for _, bad := range []string{"", "Gi", "4 parsecs", "abc"} {
		if _, ok := parseQuantity(bad); ok {
			t.Errorf("%q should not parse", bad)
		}
	}
}

func TestSameQuantity(t *testing.T) {
	if !sameQuantity("4Gi", "4096Mi") || sameQuantity("4Gi", "8Gi") || !sameQuantity("weird", "weird") || sameQuantity("weird", "other") {
		t.Fatal("sameQuantity wrong")
	}
}

func TestLeadingInt(t *testing.T) {
	if n, ok := leadingInt("4 vCPU"); !ok || n != 4 {
		t.Fatal("4 vCPU")
	}
	if _, ok := leadingInt("many"); ok {
		t.Fatal("many")
	}
}

func TestParseTimeout(t *testing.T) {
	if d, err := parseTimeout(""); err != nil || d != 5*time.Minute {
		t.Fatal("default")
	}
	if d, err := parseTimeout("90s"); err != nil || d != 90*time.Second {
		t.Fatal("90s")
	}
	for _, bad := range []string{"soon", "-1m", "0s"} {
		if _, err := parseTimeout(bad); err == nil {
			t.Errorf("%q should fail", bad)
		}
	}
}

func TestFailedStatus(t *testing.T) {
	if !isFailedStatus("ErrorUnschedulable") || !isFailedStatus("failed") || isFailedStatus("Running") || isFailedStatus("Pending") {
		t.Fatal("status classification")
	}
}
