import ActivityKit
import SwiftUI
import WidgetKit

private typealias SessionRow = SessionActivityAttributes.Row

private let monocodeBlue = Color(red: 0.31, green: 0.64, blue: 0.99)

@main
struct SessionLiveActivityWidget: Widget {
  var body: some WidgetConfiguration {
    ActivityConfiguration(for: SessionActivityAttributes.self) { context in
      LockScreenCard(state: context.state, isStale: context.isStale)
        .widgetURL(context.state.url)
    } dynamicIsland: { context in
      DynamicIsland {
        DynamicIslandExpandedRegion(.leading) {
          Label {
            Text("\(context.state.activeCount) active")
          } icon: {
            Image(systemName: context.isStale ? "clock" : "terminal")
              .foregroundStyle(monocodeBlue)
          }
          .font(.caption.weight(.semibold))
          .accessibilityLabel(context.isStale ? "Last known active sessions: \(context.state.activeCount)" : "\(context.state.activeCount) active sessions")
        }
        DynamicIslandExpandedRegion(.trailing) {
          if context.state.attentionCount > 0 {
            Text("\(context.state.attentionCount) need attention")
              .font(.caption.weight(.semibold))
              .foregroundStyle(Color.orange)
              .lineLimit(1)
              .minimumScaleFactor(0.75)
          }
        }
        DynamicIslandExpandedRegion(.bottom) {
          VStack(spacing: 1) {
            ForEach(context.state.rows) { row in
              Link(destination: row.url) {
                SessionStatusRow(row: row)
              }
              .buttonStyle(.plain)
            }
          }
        }
      } compactLeading: {
        Image(systemName: context.isStale ? "clock" : "terminal")
          .foregroundStyle(monocodeBlue)
      } compactTrailing: {
        if context.state.attentionCount > 0 {
          Text("\(context.state.attentionCount)!")
            .foregroundStyle(Color.orange)
            .accessibilityLabel("\(context.state.attentionCount) need attention")
        } else {
          Text("\(context.state.activeCount)")
            .foregroundStyle(monocodeBlue)
            .accessibilityLabel("\(context.state.activeCount) active sessions")
        }
      } minimal: {
        Image(systemName: context.isStale ? "clock" : "terminal")
          .foregroundStyle(context.state.attentionCount > 0 ? Color.orange : monocodeBlue)
      }
      .keylineTint(monocodeBlue)
      .widgetURL(context.state.url)
    }
  }
}

struct LockScreenCard: View {
  let state: SessionActivityAttributes.ContentState
  let isStale: Bool

  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      LockScreenHeader(activeCount: state.activeCount, attentionCount: state.attentionCount, isStale: isStale)
      Divider()
      VStack(spacing: 1) {
        ForEach(state.rows) { row in
          SessionStatusRow(row: row)
        }
      }
    }
    .padding(.horizontal, 14)
    .padding(.vertical, 9)
  }
}

private struct LockScreenHeader: View {
  let activeCount: Int
  let attentionCount: Int
  let isStale: Bool

  var body: some View {
    HStack(spacing: 6) {
      Image(systemName: "terminal")
        .font(.system(size: 10, weight: .bold))
        .foregroundStyle(monocodeBlue)
        .frame(width: 20, height: 18)
        .background(monocodeBlue.opacity(0.14), in: RoundedRectangle(cornerRadius: 5))
        .accessibilityHidden(true)
      Text("Monocode")
        .font(.system(size: 13, weight: .bold))
        .lineLimit(1)
      if isStale {
        Image(systemName: "clock")
          .font(.caption2)
          .foregroundStyle(.secondary)
          .accessibilityLabel("Last known status. Open Monocode to refresh.")
      }
      Spacer(minLength: 4)
      Text("\(activeCount) active")
        .monospacedDigit()
        .foregroundStyle(.secondary)
      if attentionCount > 0 {
        Text("\(attentionCount) need attention")
          .monospacedDigit()
          .foregroundStyle(Color.orange)
      }
    }
    .font(.system(size: 11, weight: .semibold))
    .lineLimit(1)
    .minimumScaleFactor(0.75)
  }
}

private struct SessionStatusRow: View {
  let row: SessionRow

  var body: some View {
    HStack(spacing: 7) {
      Image(systemName: symbol)
        .font(.system(size: 11, weight: .semibold))
        .foregroundStyle(tint)
        .frame(width: 17)
        .accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 0) {
        Text(row.title)
          .font(.system(size: 13, weight: .semibold))
          .lineLimit(1)
        if !row.project.isEmpty {
          Text(row.project)
            .font(.system(size: 10, weight: .medium))
            .foregroundStyle(.secondary)
            .lineLimit(1)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      Text(label)
        .font(.system(size: 10, weight: .semibold))
        .foregroundStyle(tint)
        .padding(.horizontal, 7)
        .padding(.vertical, 2)
        .background(tint.opacity(0.12), in: Capsule())
        .fixedSize()
    }
    .frame(minHeight: 25)
    .accessibilityElement(children: .combine)
  }

  private var label: String {
    switch row.phase {
    case .approval: return "Approval"
    case .question: return "Input"
    case .running: return "Working"
    case .ended: return "Done"
    }
  }

  private var symbol: String {
    switch row.phase {
    case .approval: return "lock"
    case .question: return "questionmark.bubble"
    case .running: return "waveform"
    case .ended: return "checkmark"
    }
  }

  private var tint: Color {
    switch row.phase {
    case .approval: return .orange
    case .question: return .purple
    case .running: return monocodeBlue
    case .ended: return Color(red: 0.20, green: 0.66, blue: 0.44)
    }
  }
}
