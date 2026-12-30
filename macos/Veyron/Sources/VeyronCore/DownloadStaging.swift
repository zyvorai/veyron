// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import Foundation

/// `WKDownload` fails when its destination already exists, which is what the save panel hands back
/// after "Replace". Such a download is written elsewhere first and swapped in when it has finished,
/// so a failed download leaves the old file alone.
public struct DownloadStaging: Equatable {
    /// The file the person chose.
    public let target: URL
    /// Where the download is written.
    public let destination: URL

    public init(target: URL, fileManager: FileManager = .default) throws {
        self.target = target
        guard fileManager.fileExists(atPath: target.path) else {
            destination = target
            return
        }
        let dir = try fileManager.url(for: .itemReplacementDirectory, in: .userDomainMask,
                                      appropriateFor: target, create: true)
        destination = dir.appendingPathComponent(target.lastPathComponent)
    }

    public func commit(fileManager: FileManager = .default) throws {
        guard destination != target else { return }
        _ = try fileManager.replaceItemAt(target, withItemAt: destination)
        discard(fileManager: fileManager)
    }

    public func discard(fileManager: FileManager = .default) {
        guard destination != target else { return }
        try? fileManager.removeItem(at: destination.deletingLastPathComponent())
    }
}
