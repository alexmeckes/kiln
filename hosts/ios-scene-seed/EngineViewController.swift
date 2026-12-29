import QuartzCore
import UIKit

/// A view whose backing layer is the CAMetalLayer the Rust renderer draws into.
final class EngineView: UIView {
  override class var layerClass: AnyClass { CAMetalLayer.self }
  var metalLayer: CAMetalLayer { layer as! CAMetalLayer }
}

/// UIScene state changes, numbered as `engine_scene_lifecycle` expects them.
enum SceneEvent: UInt32 {
  case willResignActive = 0
  case didEnterBackground = 1
  case willEnterForeground = 2
  case didBecomeActive = 3
  case didDisconnect = 4
}

/// Owns the Rust player's host pointer, its display link and the touch stream.
final class EngineViewController: UIViewController {
  private var host: UnsafeMutableRawPointer?
  private var displayLink: CADisplayLink?
  private var sceneActive = false
  private var drawableSize: (UInt32, UInt32, Double) = (0, 0, 0)
  private var touchIds: [ObjectIdentifier: UInt64] = [:]
  private var nextTouchId: UInt64 = 1

  override func loadView() {
    let view = EngineView()
    view.isMultipleTouchEnabled = true
    self.view = view
  }

  // The Rust host starts once the view has a drawable size. The scene may already be
  // active by then (layout can follow sceneDidBecomeActive), so the stored state is
  // replayed after start.
  override func viewDidLayoutSubviews() {
    super.viewDidLayoutSubviews()
    guard let view = view as? EngineView, view.bounds.width > 0, view.bounds.height > 0 else {
      return
    }
    // A view's own scale can still be 1 before UIKit has attached it to the screen.
    let scale = Double(view.window?.windowScene?.screen.scale ?? view.contentScaleFactor)
    let width = UInt32((view.bounds.width * CGFloat(scale)).rounded())
    let height = UInt32((view.bounds.height * CGFloat(scale)).rounded())
    guard let host else {
      start(view.metalLayer, width: width, height: height, scale: scale)
      return
    }
    if drawableSize != (width, height, scale) {
      drawableSize = (width, height, scale)
      engine_scene_resize(host, width, height, scale)
    }
  }

  override func viewSafeAreaInsetsDidChange() {
    super.viewSafeAreaInsetsDidChange()
    pushSafeArea()
  }

  override func didReceiveMemoryWarning() {
    super.didReceiveMemoryWarning()
    guard let host else { return }
    engine_scene_memory_warning(host)
  }

  private func start(_ layer: CAMetalLayer, width: UInt32, height: UInt32, scale: Double) {
    view.contentScaleFactor = CGFloat(scale)
    guard
      let host = engine_scene_start(Unmanaged.passUnretained(layer).toOpaque(), width, height, scale)
    else {
      // The error is in mobile-report.json. Like the winit host, leave the process.
      NSLog("engine scene: start failed")
      exit(EXIT_FAILURE)
    }
    self.host = host
    drawableSize = (width, height, scale)
    pushSafeArea()
    let link = CADisplayLink(target: self, selector: #selector(frame(_:)))
    link.preferredFramesPerSecond = 60
    link.isPaused = !sceneActive
    link.add(to: .main, forMode: .common)
    displayLink = link
    if sceneActive { engine_scene_lifecycle(host, SceneEvent.didBecomeActive.rawValue) }
  }

  private func pushSafeArea() {
    guard let host else { return }
    let insets = view.safeAreaInsets
    engine_scene_safe_area(
      host, Double(insets.top), Double(insets.left), Double(insets.bottom), Double(insets.right))
  }

  @objc private func frame(_ link: CADisplayLink) {
    guard let host else { return }
    engine_scene_frame(host, link.targetTimestamp)
  }

  func lifecycle(_ event: SceneEvent) {
    switch event {
    case .willResignActive:
      sceneActive = false
      touchIds.removeAll()
      displayLink?.isPaused = true
    case .didBecomeActive:
      sceneActive = true
    default:
      break
    }
    guard let host else { return }
    engine_scene_lifecycle(host, event.rawValue)
    switch event {
    case .didBecomeActive:
      displayLink?.isPaused = false
    case .didDisconnect:
      displayLink?.invalidate()
      displayLink = nil
      self.host = nil
    default:
      break
    }
  }

  override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
    forward(touches, phase: 0)
  }
  override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
    forward(touches, phase: 1)
  }
  override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
    forward(touches, phase: 2)
  }
  override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
    forward(touches, phase: 3)
  }

  /// Rust takes a stable id per contact, so each UITouch gets one at its start.
  private func forward(_ touches: Set<UITouch>, phase: UInt32) {
    guard let host else { return }
    for touch in touches {
      let key = ObjectIdentifier(touch)
      let id: UInt64
      if phase == 0 {
        id = nextTouchId
        nextTouchId += 1
        touchIds[key] = id
      } else if let known = touchIds[key] {
        id = known
        if phase >= 2 { touchIds[key] = nil }
      } else {
        continue
      }
      let point = touch.location(in: view)
      engine_scene_touch(host, id, phase, Double(point.x), Double(point.y))
    }
  }
}
