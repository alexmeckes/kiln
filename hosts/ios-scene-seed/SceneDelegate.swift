import UIKit

/// Creates the window and forwards the scene's state changes to the Rust player.
/// The ObjC name is what `UISceneDelegateClassName` in Info.plist.template refers to.
@objc(SceneDelegate)
final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
  var window: UIWindow?
  private var controller: EngineViewController?

  func scene(
    _ scene: UIScene, willConnectTo session: UISceneSession,
    options connectionOptions: UIScene.ConnectionOptions
  ) {
    guard let windowScene = scene as? UIWindowScene else { return }
    let controller = EngineViewController()
    let window = UIWindow(windowScene: windowScene)
    window.rootViewController = controller
    window.makeKeyAndVisible()
    self.window = window
    self.controller = controller
  }

  func sceneWillResignActive(_ scene: UIScene) { controller?.lifecycle(.willResignActive) }
  func sceneDidEnterBackground(_ scene: UIScene) { controller?.lifecycle(.didEnterBackground) }
  func sceneWillEnterForeground(_ scene: UIScene) { controller?.lifecycle(.willEnterForeground) }
  func sceneDidBecomeActive(_ scene: UIScene) { controller?.lifecycle(.didBecomeActive) }
  func sceneDidDisconnect(_ scene: UIScene) {
    controller?.lifecycle(.didDisconnect)
    controller = nil
    window = nil
  }
}
