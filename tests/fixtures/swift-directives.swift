import Foundation

struct RetryPolicy {
    let attempts: Int
    let delay: TimeInterval

    func nextDelay(after attempt: Int) -> TimeInterval {
        #if DEBUG
        return 0
        #else
        return delay * Double(attempt)
        #endif
    }
}

final class QueryBuilder {
    private var parts: [String] = []

    func select(_ field: String) -> QueryBuilder {
        parts.append(field)
        return self
    }

    func build() -> String {
        let template = #"query Items { items { "# + parts.joined(separator: " ") + " } }"
        #if DEBUG
        print(template)
        #endif
        return template
    }
}

func makePolicy(debug: Bool) -> RetryPolicy {
    #if os(iOS)
    let base = 0.5
    #else
    let base = 1.0
    #endif
    return RetryPolicy(attempts: debug ? 1 : 3, delay: base)
}

func describe(_ policy: RetryPolicy) -> String {
    #"attempts: \#(policy.attempts), delay: \#(policy.delay)"#
}
