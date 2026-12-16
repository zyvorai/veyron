// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The frameworks: each is a list of controls. A control names the automated checks that bear on it,
//! or none, in which case it is manual and carries the guidance for the person who answers it.
//!
//! The mapping from a requirement to a Veyron check is Veyron's own reading, not an official
//! crosswalk, and a check covers the technical part of a requirement only. The requirement numbers
//! follow the public text of each standard; check them against the version you are held to.

use super::checks::{CheckId::*, CheckRef, c, with};

#[derive(Debug)]
pub struct ControlDef {
    /// Requirement number as the standard writes it.
    pub id: &'static str,
    pub title: &'static str,
    /// The automated checks behind this control. Empty means manual.
    pub checks: &'static [CheckRef],
    /// For a manual control: what a person must verify and keep as evidence. For an automated one:
    /// what the checks do not cover.
    pub guidance: &'static str,
}

#[derive(Debug)]
pub struct FrameworkDef {
    pub id: &'static str,
    pub title: &'static str,
    pub version: &'static str,
    pub controls: &'static [ControlDef],
}

const BACKUP_HOURS: u32 = 48;

const fn m(id: &'static str, title: &'static str, guidance: &'static str) -> ControlDef {
    ControlDef {
        id,
        title,
        checks: &[],
        guidance,
    }
}

const fn a(
    id: &'static str,
    title: &'static str,
    checks: &'static [CheckRef],
    guidance: &'static str,
) -> ControlDef {
    ControlDef {
        id,
        title,
        checks,
        guidance,
    }
}

pub const PCI_DSS: FrameworkDef = FrameworkDef {
    id: "pci-dss",
    title: "PCI DSS",
    version: "v4.0",
    controls: &[
        a(
            "1.3.1",
            "Inbound traffic to the cardholder data environment is restricted",
            &[c(NetworkPolicy)],
            "Veyron checks that a NetworkPolicy exists in each namespace with Machines, not that it is strict enough or that the CDE is scoped correctly.",
        ),
        a(
            "1.3.2",
            "Outbound traffic from the cardholder data environment is restricted",
            &[c(EgressRestricted)],
            "Veyron reads the outbound policy of user-mode Machines only; bridged guests and traffic outside the cluster are not covered.",
        ),
        m(
            "2.2.1",
            "Configuration standards are developed, implemented and maintained",
            "Keep the hardening standard for each system type and the evidence that systems follow it. The CIS and NIST scores on the Compliance page cover part of this for Machines.",
        ),
        a(
            "3.5.1",
            "Stored account data is rendered unreadable",
            &[c(EncryptionAtRest)],
            "Veyron does not know where account data lives. It checks that Machine disks sit on storage classes that declare encryption; application-level or database encryption is yours to evidence.",
        ),
        m(
            "3.6.1",
            "Cryptographic keys that protect stored account data are protected",
            "Document key custody, storage and access, and keep the key-management procedure. Veyron does not read your KMS.",
        ),
        a(
            "4.2.1",
            "Strong cryptography protects account data in transit over open networks",
            &[c(TlsIngress)],
            "Only Ingress objects are read. TLS versions and cipher suites, other exposure and traffic between services are not judged.",
        ),
        m(
            "5.2.1",
            "Anti-malware is deployed on systems at risk from malware",
            "Show the anti-malware or equivalent control on each in-scope Machine and that it updates and scans. Veyron has no view inside guests.",
        ),
        m(
            "6.3.3",
            "Security patches are installed within the required time",
            "Show patch state for the guest operating systems and the Kubernetes nodes against your patch window. Veyron cannot read patch state of guests; use your patch tooling.",
        ),
        a(
            "7.2.2",
            "Access is assigned by job function and least privilege",
            &[c(RbacClusterAdmin), c(RbacWildcard)],
            "Veyron checks cluster-admin bindings and wildcard roles. Whether each person's access matches their job is for your access review.",
        ),
        a(
            "8.3.1",
            "All user access is authenticated",
            &[c(SsoConfigured)],
            "Veyron checks that single sign-on is configured on its API. It cannot see local accounts on guests or other systems.",
        ),
        m(
            "8.4.2",
            "MFA is required for all access into the cardholder data environment",
            "Show the MFA setting in your identity provider and that it covers every route into the CDE. Veyron can see that SSO is configured, not that MFA is enforced.",
        ),
        a(
            "8.6.3",
            "Passwords for application and system accounts are protected and changed",
            &[c(ApiKeyHygiene), c(SecretsHandling)],
            "Veyron checks API key expiry and scans Machine definitions for literal secrets. Rotation of secrets held elsewhere is not read.",
        ),
        m(
            "10.2.1",
            "Audit logs are enabled and active for all system components",
            "Show audit logging on the Kubernetes API server, the nodes and each guest. Veyron's own audit trail is checked under 10.3.3, 10.3.4 and 10.5.1; API server audit settings are not readable.",
        ),
        a(
            "10.3.3",
            "Audit log files are promptly backed up to a central log server",
            &[c(SiemForwarding)],
            "Veyron checks that an export backend is configured and its last push succeeded.",
        ),
        a(
            "10.3.4",
            "File integrity monitoring or change detection protects audit logs",
            &[c(AuditChain)],
            "Veyron verifies the hash chain of its own stored audit window; it cannot detect a removed tail or a fully recomputed chain.",
        ),
        m(
            "10.4.1",
            "Audit logs are reviewed at least daily",
            "Keep the review procedure and the evidence of reviews (tickets or sign-off). Veyron does not record who reviewed what.",
        ),
        a(
            "10.5.1",
            "Audit log history is retained for at least 12 months, with 3 months immediately available",
            &[with(AuditRetention, 365)],
            "Veyron's local log keeps only the newest events. Retention in a SIEM is not readable, so with a SIEM configured this reports manual.",
        ),
        m(
            "11.3.1",
            "Internal vulnerability scans are performed at least quarterly",
            "Keep the scan reports and the rescans after fixes. Machine scanning from Veyron needs VEYRON_TRIVY_URL and is not part of this check.",
        ),
        m(
            "11.4.1",
            "A penetration testing methodology is defined and tests are performed",
            "Keep the pen test report, scope and remediation evidence.",
        ),
        m(
            "12.1.1",
            "An overall information security policy is established and kept current",
            "Keep the signed policy and its review history.",
        ),
        m(
            "12.10.1",
            "An incident response plan exists and is ready to be activated",
            "Keep the plan, the roles and the test (tabletop) records.",
        ),
    ],
};

pub const HIPAA: FrameworkDef = FrameworkDef {
    id: "hipaa",
    title: "HIPAA Security Rule",
    version: "45 CFR 164.308-316",
    controls: &[
        m(
            "164.308(a)(1)(ii)(A)",
            "Risk analysis",
            "Keep the written, current risk analysis covering where ePHI lives in this cluster. Veyron cannot know which Machines hold ePHI.",
        ),
        m(
            "164.308(a)(1)(ii)(B)",
            "Risk management",
            "Keep the risk management plan and the decisions on residual risk (waivers on this page can record accepted technical gaps).",
        ),
        m(
            "164.308(a)(2)",
            "Assigned security responsibility",
            "Name the security official and keep the designation on file.",
        ),
        a(
            "164.308(a)(3)(ii)(C)",
            "Termination procedures (credentials end when access ends)",
            &[c(ApiKeyHygiene)],
            "Veyron checks that active API keys expire. Removing a person's access across all systems is a process to evidence.",
        ),
        m(
            "164.308(a)(5)(i)",
            "Security awareness and training",
            "Keep training records for the workforce with access to ePHI.",
        ),
        a(
            "164.308(a)(5)(ii)(D)",
            "Password management",
            &[c(SecretsHandling)],
            "Veyron scans Machine definitions for literal secrets. Password policy on guests and other systems is not read.",
        ),
        m(
            "164.308(a)(5)(ii)(B)",
            "Protection from malicious software",
            "Show the anti-malware control on in-scope systems. Veyron has no view inside guests.",
        ),
        m(
            "164.308(a)(6)(i)",
            "Security incident procedures",
            "Keep the incident response procedure and incident records.",
        ),
        a(
            "164.308(a)(7)(ii)(A)",
            "Data backup plan",
            &[with(BackupRecency, BACKUP_HOURS)],
            "Veyron checks for a successful MachineBackup within 48 hours for every Machine; it does not test restores here (see DR plans) and does not read Velero backups.",
        ),
        m(
            "164.308(a)(7)(ii)(B)",
            "Disaster recovery plan",
            "Keep the written DR plan. The DR plans page records RTO and RPO targets and restore tests for Machines, but the plan itself is a document.",
        ),
        m(
            "164.308(a)(8)",
            "Evaluation (periodic technical and non-technical review)",
            "Keep the dated evaluations. A run of this report is one input, not the evaluation.",
        ),
        m(
            "164.308(b)(1)",
            "Business associate contracts",
            "Keep signed business associate agreements for every vendor that touches ePHI.",
        ),
        m(
            "164.310(a)(1)",
            "Facility access controls (physical safeguards)",
            "Keep evidence of physical access controls for the hosts. Veyron cannot see the data centre.",
        ),
        a(
            "164.312(a)(1)",
            "Access control",
            &[
                c(RbacClusterAdmin),
                c(RbacWildcard),
                c(NetworkPolicy),
                c(EgressRestricted),
            ],
            "Veyron checks cluster-admin bindings, wildcard roles, NetworkPolicy presence and Machine outbound policy. Who may see which ePHI is for your access review.",
        ),
        m(
            "164.312(a)(2)(ii)",
            "Emergency access procedure",
            "Document and test how ePHI is reached in an emergency (break-glass accounts) and how that use is reviewed.",
        ),
        m(
            "164.312(a)(2)(iii)",
            "Automatic logoff",
            "Show session timeouts in the console identity provider and in the applications that show ePHI.",
        ),
        a(
            "164.312(a)(2)(iv)",
            "Encryption and decryption of ePHI at rest (addressable)",
            &[c(EncryptionAtRest)],
            "Veyron checks that Machine disks sit on storage classes that declare encryption. If you decide encryption is not reasonable, the standard requires that decision to be documented.",
        ),
        a(
            "164.312(b)",
            "Audit controls",
            &[c(AuditChain), c(SiemForwarding)],
            "Veyron verifies the hash chain of its audit window and that events are forwarded. Review of the logs is a process.",
        ),
        a(
            "164.312(c)(1)",
            "Integrity (ePHI is not improperly altered)",
            &[c(ImageProvenance)],
            "Veyron checks that Machine images are digest-pinned and fetched with TLS verification. Integrity of the ePHI itself is outside this check.",
        ),
        a(
            "164.312(d)",
            "Person or entity authentication",
            &[c(SsoConfigured)],
            "Veyron checks that single sign-on is configured on its API. MFA enforcement lives in your identity provider and is not read.",
        ),
        a(
            "164.312(e)(1)",
            "Transmission security",
            &[c(TlsIngress)],
            "Only Ingress objects are read. Traffic between services and other exposure is not judged.",
        ),
        a(
            "164.316(b)(2)(i)",
            "Documentation and records retained for 6 years",
            &[with(AuditRetention, 2190)],
            "The six-year rule is for the required documentation. Veyron applies it to the audit trail as a conservative reading; decide whether that is your standard. With a SIEM configured this reports manual.",
        ),
    ],
};

pub const SOC2: FrameworkDef = FrameworkDef {
    id: "soc2",
    title: "SOC 2",
    version: "2017 Trust Services Criteria (Security, Availability, Confidentiality)",
    controls: &[
        m(
            "CC1.1",
            "Control environment: commitment to integrity and ethical values",
            "Keep the code of conduct, its acknowledgement and the board or management oversight records.",
        ),
        m(
            "CC2.1",
            "Communication: relevant, quality information supports internal control",
            "Keep the evidence of how control information is gathered and communicated.",
        ),
        m(
            "CC3.1",
            "Risk assessment: objectives are specified so risks can be identified",
            "Keep the risk assessment and its review dates.",
        ),
        m(
            "CC4.1",
            "Monitoring: ongoing and separate evaluations of controls",
            "Keep the monitoring plan and results. Scheduled runs of this report are one input; the criterion is about your evaluation process.",
        ),
        m(
            "CC5.2",
            "Control activities over technology",
            "Keep the policies for technology general controls and evidence they operate.",
        ),
        a(
            "CC6.1",
            "Logical access security software, infrastructure and architectures",
            &[c(EncryptionAtRest), c(SsoConfigured), c(SecretsHandling)],
            "Veyron checks encrypted storage classes, SSO and literal secrets in Machine definitions. The full criterion also covers asset inventory and key management.",
        ),
        a(
            "CC6.2",
            "Credentials are issued and removed as access changes",
            &[c(ApiKeyHygiene)],
            "Veyron checks that active API keys expire. User provisioning and removal across systems is a process to evidence.",
        ),
        a(
            "CC6.3",
            "Access is granted by role and removed when no longer needed",
            &[c(RbacClusterAdmin), c(RbacWildcard)],
            "Veyron checks cluster-admin bindings and wildcard roles. The access review itself is yours to evidence.",
        ),
        m(
            "CC6.4",
            "Physical access to facilities and assets is restricted",
            "Keep physical access controls and logs for the hosting location, or the provider's attestation.",
        ),
        m(
            "CC6.5",
            "Assets are disposed of when no longer required",
            "Keep the disposal and data-wiping procedure and records for disks and hosts.",
        ),
        a(
            "CC6.6",
            "Boundary protection against threats from outside the system",
            &[c(NetworkPolicy), c(EgressRestricted)],
            "Veyron checks NetworkPolicy presence and Machine outbound policy. Firewalls and perimeter controls outside the cluster are not read.",
        ),
        a(
            "CC6.7",
            "Transmission of information is protected",
            &[c(TlsIngress)],
            "Only Ingress objects are read. Traffic between services and other exposure is not judged.",
        ),
        m(
            "CC6.8",
            "Controls prevent or detect malicious software",
            "Show anti-malware or equivalent controls on in-scope systems. Veyron has no view inside guests.",
        ),
        m(
            "CC7.1",
            "Detection and monitoring of new vulnerabilities and configuration changes",
            "Keep vulnerability scan results and patch state for guests and nodes. Veyron cannot read guest patch state.",
        ),
        a(
            "CC7.2",
            "Monitoring for anomalies and security events",
            &[c(SiemForwarding), c(AuditChain)],
            "Veyron checks that events are forwarded and that its audit chain verifies. Detection rules and their response are yours to evidence.",
        ),
        m(
            "CC7.3",
            "Security events are evaluated to decide whether they are incidents",
            "Keep the triage procedure and records of evaluated events.",
        ),
        m(
            "CC7.4",
            "Security incidents are responded to",
            "Keep the incident response plan, incident tickets and post-incident reviews.",
        ),
        a(
            "CC8.1",
            "Changes to infrastructure and software are authorised, tested and approved",
            &[c(ImageProvenance)],
            "Veyron checks that Machine images are digest-pinned and fetched with TLS verification. Change approval, testing and rollout records are yours to evidence.",
        ),
        m(
            "CC9.2",
            "Vendor and business partner risk is managed",
            "Keep vendor assessments and contracts.",
        ),
        m(
            "A1.1",
            "Capacity is monitored and managed",
            "Keep the capacity monitoring evidence. The Capacity and Failover headroom pages show current figures but are not a control record.",
        ),
        a(
            "A1.2",
            "Backup and recovery infrastructure protects against data loss",
            &[with(BackupRecency, BACKUP_HOURS)],
            "Veyron checks for a successful MachineBackup within 48 hours for every Machine. Velero backups and offsite copies are not read.",
        ),
        m(
            "A1.3",
            "Recovery plan procedures are tested",
            "Keep the restore test results. The DR plans page runs and records restore tests for Machines; point to those runs as evidence.",
        ),
        a(
            "C1.1",
            "Confidential information is identified and protected",
            &[c(EncryptionAtRest)],
            "Veyron does not know which data is confidential. It checks that Machine disks sit on storage classes that declare encryption.",
        ),
    ],
};

pub const FRAMEWORKS: &[&FrameworkDef] = &[&PCI_DSS, &HIPAA, &SOC2];

pub const SUPPORTED: &str = "pci-dss, hipaa, soc2";

/// Find a framework by id (`pci-dss`, `hipaa`, `soc2`; common spellings are accepted).
pub fn framework(id: &str) -> Option<&'static FrameworkDef> {
    let norm = id.trim().to_ascii_lowercase().replace('_', "-");
    let norm = match norm.as_str() {
        "pci" | "pcidss" => "pci-dss",
        "soc-2" => "soc2",
        other => other,
    };
    FRAMEWORKS.iter().copied().find(|f| f.id == norm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn framework_lookup_and_aliases() {
        assert_eq!(framework("pci-dss").unwrap().id, "pci-dss");
        assert_eq!(framework("PCI_DSS").unwrap().id, "pci-dss");
        assert_eq!(framework("soc-2").unwrap().id, "soc2");
        assert_eq!(framework("hipaa").unwrap().id, "hipaa");
        assert!(framework("iso27001").is_none());
        assert!(framework("").is_none());
    }

    #[test]
    fn control_ids_are_unique_and_every_control_has_guidance() {
        for f in FRAMEWORKS {
            let mut seen = HashSet::new();
            for c in f.controls {
                assert!(seen.insert(c.id), "{} repeats {}", f.id, c.id);
                assert!(!c.guidance.is_empty(), "{} {}", f.id, c.id);
                assert!(!c.title.is_empty());
            }
        }
    }

    #[test]
    fn every_framework_has_automated_and_manual_controls() {
        for f in FRAMEWORKS {
            let auto = f.controls.iter().filter(|c| !c.checks.is_empty()).count();
            let manual = f.controls.len() - auto;
            assert!(auto >= 8, "{} has {auto} automated", f.id);
            assert!(manual >= 8, "{} has {manual} manual", f.id);
        }
    }

    #[test]
    fn every_check_is_used_by_some_framework() {
        use super::super::checks::ALL_CHECKS;
        for id in ALL_CHECKS {
            assert!(
                FRAMEWORKS.iter().any(|f| f
                    .controls
                    .iter()
                    .any(|c| c.checks.iter().any(|r| r.id == *id))),
                "{id:?} is not used"
            );
        }
    }
}
