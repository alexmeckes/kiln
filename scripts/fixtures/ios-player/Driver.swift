import XCTest

final class Driver: XCTestCase {
  private var source: URL!
  private var output: URL!

  private func read() throws -> [String: Any] {
    try JSONSerialization.jsonObject(with: Data(contentsOf: source)) as! [String: Any]
  }
  private func number(_ report: [String: Any], _ key: String) -> Int {
    (report[key] as? NSNumber)?.intValue ?? 0
  }
  private func wait(_ name: String, _ predicate: ([String: Any]) -> Bool) throws -> [String: Any] {
    let deadline = Date().addingTimeInterval(30)
    while Date() < deadline {
      if let r = try? read() {
        if let error = r["error"] as? String { throw NSError(domain: error, code: 1) }
        if predicate(r) {
          try JSONSerialization.data(withJSONObject: r, options: [.prettyPrinted, .sortedKeys])
            .write(to: output.appendingPathComponent(name + ".json"), options: .atomic)
          return r
        }
      }
      Thread.sleep(forTimeInterval: 0.1)
    }
    throw NSError(domain: "Timed out waiting for " + name, code: 1)
  }
  func testMobileLifecycle() throws {
    continueAfterFailure = false
    let environment = ProcessInfo.processInfo.environment
    source = URL(fileURLWithPath: try XCTUnwrap(environment["ENGINE_REPORT_PATH"]))
    output = URL(fileURLWithPath: try XCTUnwrap(environment["ENGINE_EVIDENCE_PATH"]))
    let app = XCUIApplication(bundleIdentifier: "com.engine.mobilefixture")
    defer { app.terminate() }
    app.launch()
    let initial = try wait("initial") {
      self.number($0, "presented_frames") > 0 && $0["focused"] as? Bool == true
    }
    let viewport = try XCTUnwrap(initial["viewport"] as? [String: Any])
    let rect = try XCTUnwrap(viewport["content_rect"] as? [Double])
    let scale = try XCTUnwrap(viewport["scale"] as? Double)
    let origin = app.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0))
    var tap = [95.0, 200.0]
    if let text = environment["ENGINE_ACCEPTANCE_TAP"] {
      tap = text.split(separator: ",").compactMap { Double($0) }
      XCTAssertEqual(tap.count, 2, "ENGINE_ACCEPTANCE_TAP is X,Y")
    }
    let control = origin.withOffset(CGVector(dx: tap[0] + rect[0] / scale, dy: tap[1] + rect[1] / scale))
    control.press(forDuration: 0.5)
    let touched = try wait("touched") {
      self.number($0, "touch_events") >= 2 && self.number($0, "action_samples") > 0
    }
    XCTAssertGreaterThan(number(touched, "action_samples"), 0)
    try app.screenshot().pngRepresentation.write(to: output.appendingPathComponent("ios.png"))
    XCUIDevice.shared.press(.home)
    let background = try wait("background") {
      $0["focused"] as? Bool == false && $0["effective_state"] as? String == "background"
    }
    Thread.sleep(forTimeInterval: 1)
    XCTAssertEqual(
      try read()["checkpoint_hash"] as? String, background["checkpoint_hash"] as? String)
    app.activate()
    let resumed = try wait("resumed") {
      self.number($0, "resumes") > self.number(initial, "resumes")
        && self.number($0, "presented_frames") > 0 && $0["focused"] as? Bool == true
        && self.number($0, "tick") > self.number(background, "tick")
    }
    XCTAssertEqual(number(resumed, "action_samples"), number(background, "action_samples"))
    XCUIDevice.shared.press(.home)
    let saved = try wait("saved") {
      $0["focused"] as? Bool == false && $0["effective_state"] as? String == "background"
        && self.number($0, "tick") >= self.number(resumed, "tick")
    }
    app.terminate()
    app.launch()
    let restored = try wait("relaunched") {
      $0["loaded_save"] as? Bool == true && $0["focused"] as? Bool == true
        && self.number($0, "presented_frames") > 0
    }
    XCTAssertEqual(
      restored["restored_checkpoint_hash"] as? String, saved["checkpoint_hash"] as? String)
  }
}
