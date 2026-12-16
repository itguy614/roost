import Testing
@testable import NotificationCore

struct NotificationEventRouteTests {
    private let uuid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
    private let lineage = "0123456789abcdef0123456789abcdef"

    @Test func acceptsCanonicalEventRoute() {
        let raw = "roost://event/\(uuid)?lineage=\(lineage)"
        let route = NotificationEventRoute(untrusted: raw)
        #expect(route?.id.uuidString.lowercased() == uuid)
        #expect(route?.lineage == lineage)
        #expect(route?.canonicalURL == raw)
    }

    @Test func onlyDefaultActionOpensTheEventRoute() {
        for action in ["com.apple.UNNotificationDefaultActionIdentifier",
                       "com.apple.UNNotificationDismissActionIdentifier", "custom-action"] {
            var opened = 0
            var completed = 0
            handleNotificationActivation(action: action,
                                         defaultAction: "com.apple.UNNotificationDefaultActionIdentifier",
                                         openRoute: { opened += 1 }, completion: { completed += 1 })
            #expect(opened == (action == "com.apple.UNNotificationDefaultActionIdentifier" ? 1 : 0))
            #expect(completed == 1)
        }
    }

    @Test(arguments: [
        "roost://user@event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef",
        "roost://event:80/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef",
        "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa/extra?lineage=0123456789abcdef0123456789abcdef",
        "ROOST://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef",
        "roost://event/AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA?lineage=0123456789abcdef0123456789abcdef",
        "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef&lineage=0123456789abcdef0123456789abcdef",
        "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abc%2F",
        "roost://event/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?lineage=0123456789abcdef0123456789abcdef#fragment",
    ])
    func rejectsUntrustedNonCanonicalRoutes(raw: String) {
        #expect(NotificationEventRoute(untrusted: raw) == nil)
    }
}
