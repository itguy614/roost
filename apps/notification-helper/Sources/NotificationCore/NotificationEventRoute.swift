import Foundation

public func handleNotificationActivation(action: String, defaultAction: String,
                                         openRoute: () -> Void, completion: () -> Void) {
    defer { completion() }
    guard action == defaultAction else { return }
    openRoute()
}

public struct NotificationEventRoute: Equatable, Sendable {
    public let id: UUID
    public let lineage: String

    public var canonicalURL: String {
        "roost://event/\(id.uuidString.lowercased())?lineage=\(lineage)"
    }

    public init?(untrusted raw: String) {
        guard raw.utf8.count <= 512,
              let components = URLComponents(string: raw),
              components.scheme == "roost", components.host == "event",
              components.user == nil, components.password == nil,
              components.port == nil, components.fragment == nil else { return nil }
        let path = components.percentEncodedPath
        guard path.hasPrefix("/"), !path.dropFirst().contains("/") else { return nil }
        let idText = String(path.dropFirst())
        guard let id = UUID(uuidString: idText), id.uuidString.lowercased() == idText,
              let items = components.queryItems, items.count == 1,
              items[0].name == "lineage", let lineage = items[0].value,
              lineage.utf8.count == 32,
              lineage.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { return nil }
        let canonical = "roost://event/\(idText)?lineage=\(lineage)"
        guard raw == canonical else { return nil }
        self.id = id
        self.lineage = lineage
    }

    public var url: URL? { URL(string: canonicalURL) }
}
