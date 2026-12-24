import ActivityKit
import Foundation

struct SessionActivityAttributes: ActivityAttributes {
  struct Row: Codable, Hashable, Identifiable {
    enum Phase: String, Codable {
      case running, approval, question, ended
    }

    let sessionID: String
    let title: String
    let project: String
    let url: URL
    let phase: Phase
    var id: String { sessionID }
  }

  struct ContentState: Codable, Hashable {
    var rows: [Row]
    let activeCount: Int
    let attentionCount: Int

    var url: URL? { rows.first?.url }

    init(rows: [Row], activeCount: Int, attentionCount: Int) {
      self.rows = rows
      self.activeCount = activeCount
      self.attentionCount = attentionCount
    }

    init(from decoder: Decoder) throws {
      let values = try decoder.container(keyedBy: CodingKeys.self)
      if let rows = try values.decodeIfPresent([Row].self, forKey: .rows) {
        self.init(
          rows: rows,
          activeCount: try values.decode(Int.self, forKey: .activeCount),
          attentionCount: try values.decode(Int.self, forKey: .attentionCount)
        )
      } else {
        // An activity can outlive an app update. Preserve the previous card
        // until Monocode can publish the new list.
        let row = try Row(from: decoder)
        let count = try decoder.container(keyedBy: LegacyKeys.self).decode(Int.self, forKey: .count)
        let waiting = row.phase == .approval || row.phase == .question
        self.init(rows: [row], activeCount: count, attentionCount: waiting ? 1 : 0)
      }
    }

    private enum LegacyKeys: String, CodingKey { case count }
  }

  let desktopID: String
}
