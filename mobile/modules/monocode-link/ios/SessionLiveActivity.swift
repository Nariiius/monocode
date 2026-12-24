import ActivityKit
import UIKit

@MainActor
final class SessionLiveActivity {
  typealias SessionActivity = Activity<SessionActivityAttributes>
  typealias State = SessionActivityAttributes.ContentState

  private struct Snapshot: Decodable {
    let desktopID: String?
    let connected: Bool
    let current: State?
    let activeSessionIDs: Set<String>
    let visibleSessionIDs: [String]
  }

  static let shared = SessionLiveActivity()

  private var lastRequestedSessionIDs: Set<String> = []
  private var pending: Task<Void, Error>?

  func sync(_ json: String) async throws {
    let snapshot = try JSONDecoder().decode(Snapshot.self, from: Data(json.utf8))
    let previous = pending
    let task = Task {
      _ = await previous?.result
      try await apply(snapshot)
    }
    pending = task
    try await task.value
  }

  private func apply(_ snapshot: Snapshot) async throws {
    var activity: SessionActivity?
    for existing in SessionActivity.activities {
      if existing.attributes.desktopID == snapshot.desktopID && activity == nil {
        activity = existing
      } else {
        await existing.end(nil, dismissalPolicy: .immediate)
        lastRequestedSessionIDs = []
      }
    }

    guard let desktopID = snapshot.desktopID else {
      lastRequestedSessionIDs = []
      return
    }
    guard snapshot.connected else {
      if let activity, activity.content.state.rows.contains(where: {
        !snapshot.visibleSessionIDs.contains($0.id)
      }) {
        await activity.end(nil, dismissalPolicy: .immediate)
        lastRequestedSessionIDs = []
      }
      return
    }

    guard !snapshot.activeSessionIDs.isEmpty else {
      lastRequestedSessionIDs = []
      guard let activity else { return }
      if let final = snapshot.current.flatMap(fitting) {
        await activity.end(
          ActivityContent(state: final, staleDate: nil),
          dismissalPolicy: .after(Date().addingTimeInterval(120))
        )
      } else {
        await activity.end(nil, dismissalPolicy: .immediate)
      }
      return
    }

    guard let state = snapshot.current.flatMap(fitting) else { return }
    let now = Date()
    let content = ActivityContent(state: state, staleDate: now.addingTimeInterval(75))
    if let activity {
      lastRequestedSessionIDs = snapshot.activeSessionIDs
      if activity.content.state != state || (activity.content.staleDate?.timeIntervalSince(now) ?? 0) < 45 {
        await activity.update(content)
      }
    } else if !snapshot.activeSessionIDs.isSubset(of: lastRequestedSessionIDs),
              ActivityAuthorizationInfo().areActivitiesEnabled,
              UIApplication.shared.applicationState == .active {
      _ = try SessionActivity.request(
        attributes: SessionActivityAttributes(desktopID: desktopID),
        content: content
      )
      lastRequestedSessionIDs = snapshot.activeSessionIDs
    }
  }

  private func fitting(_ state: State) -> State? {
    var result = state
    // Leave room in ActivityKit's 4 KB budget for the desktop attributes.
    while !result.rows.isEmpty {
      if let data = try? JSONEncoder().encode(result), data.count <= 3_500 {
        return result
      }
      result.rows.removeLast()
    }
    return nil
  }
}
