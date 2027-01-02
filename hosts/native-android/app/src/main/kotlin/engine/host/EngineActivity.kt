package engine.host

import android.annotation.SuppressLint
import android.app.Activity
import android.app.ActivityManager
import android.app.Application
import android.content.ComponentCallbacks2
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.view.Choreographer
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.FrameLayout
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.core.content.pm.PackageInfoCompat
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import engine.services.EngineModuleContext
import engine.services.Registry
import java.io.File
import java.util.Locale

/**
 * The Android shell over the Engine Embedding ABI (`docs/mobile-hosts.md`): a `SurfaceView`
 * whose `surfaceDestroyed` hands the window back synchronously (J6), `Choreographer` frames while
 * the engine asks for them (C4), edge-to-edge insets (U1), the engine's back callback toggled by
 * `EH_STATE_WANTS_BACK` with any other Back sending the task to the back (U4), audio focus, memory trims, a cover
 * with the splash picture over the surface until `EH_STATE_PRESENTED` (C3) and the fault screen (F2). The activity
 * is never recreated (`configChanges`).
 */
class EngineActivity : ComponentActivity() {
    private lateinit var host: EngineHost
    private lateinit var registry: Registry
    private lateinit var surfaceView: SurfaceView
    private lateinit var cover: View
    private lateinit var faultView: FaultView
    private lateinit var environment: EnvironmentObserver
    private lateinit var clock: ClockObserver
    private lateinit var audio: AudioObserver
    // U4: the engine's callback, enabled exactly while EH_STATE_WANTS_BACK. It is added after
    // homeCallback, so it runs first whenever it is enabled.
    private val backCallback = object : OnBackPressedCallback(false) {
        override fun handleOnBackPressed() {
            // MH-04b: the line scripts/check-android-back.py reads.
            val consumed = host.back()
            Log.i(TAG, "engine back consumed=$consumed")
            if (!consumed) sendTaskBack()
        }
    }

    // U4 (EN-38, EI-925): every other Back. It is always enabled, so the platform default never runs:
    // that default can finish the root activity (it did on API 36).
    private val homeCallback = object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() = sendTaskBack()
    }

    /** Back that nothing consumed sends the task home and keeps the activity, as the winit adapter does. */
    private fun sendTaskBack() {
        Log.i(TAG, "engine back home moved=${moveTaskToBack(true)}")
    }

    private var coverHidePending = false
    private val hideCover = Runnable {
        coverHidePending = false
        cover.visibility = View.GONE
        cover.background = null // frees the bitmap
    }
    private var started = false
    private var resumed = false
    private var framesWanted = false
    private var framePosted = false
    private var preferredHz = 0f
    private val frameCallback = Choreographer.FrameCallback { nanos ->
        framePosted = false
        if (framesWanted && started) {
            host.frame(nanos)
            scheduleFrame()
        }
    }

    private inner class ShellContext : EngineModuleContext {
        override fun send(message: ByteArray) = host.send(message)

        override val activity: Activity get() = this@EngineActivity

        override val application: Application get() = this@EngineActivity.application

        override fun lab(event: ByteArray) = host.postLab(event)

        override fun log(level: Int, message: String) = host.write(level, message)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        val splash = installSplashScreen()
        super.onCreate(savedInstanceState)

        WindowCompat.setDecorFitsSystemWindows(window, false)
        val root = FrameLayout(this)
        surfaceView = SurfaceView(this)
        // A gesture that starts on the cover never reaches the surface.
        cover = View(this).apply {
            isClickable = true
            isFocusable = false
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        faultView = FaultView(this, ::restart, ::exportSaves, ::startNew)
        root.addView(surfaceView, ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        root.addView(cover, ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        root.addView(faultView, ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        setContentView(root)
        // The system splash goes at once: a fade or zoom would move over the same picture.
        splash.setOnExitAnimationListener { it.remove() }
        showCover()
        hideStatusBar()

        host = EngineHost(applicationContext, { registry.router }, hostListener)
        registry = Registry(GeneratedModules.factories, GeneratedModules.ids, ShellContext())
        environment = EnvironmentObserver(this) { thermal, flags, text -> host.environment(thermal, flags, text) }
        clock = ClockObserver(this) { host.clockChanged() }
        audio = AudioObserver(this) { event -> host.audio(event) }

        ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
            reportInsets(insets, view.width, view.height)
            insets
        }
        surfaceView.holder.addCallback(surfaceCallback)
        surfaceView.setOnTouchListener { _, event -> touch(event) }
        onBackPressedDispatcher.addCallback(homeCallback)        // no owner: added now, lowest priority
        onBackPressedDispatcher.addCallback(this, backCallback)  // added at each ON_START, after homeCallback

        // R4: modules exist before prepare, so a notifications module can set its delegate early.
        registry.onCreate(this, savedInstanceState)
        environment.baseline()
        host.start(buildConfig())
    }

    private fun hideStatusBar() {
        WindowInsetsControllerCompat(window, window.decorView).apply {
            hide(WindowInsetsCompat.Type.statusBars())
            systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    }

    /** A7, D1, D3: everything the shell tells the engine at prepare. */
    private fun buildConfig(): EngineConfig {
        val info = packageManager.getPackageInfo(packageName, 0)
        val meta = packageManager.getApplicationInfo(packageName, PackageManager.GET_META_DATA).metaData
        val diagnostics = meta?.getBoolean(META_DEV_DIAGNOSTICS, false) == true
        val tablet = resources.configuration.smallestScreenWidthDp >= 600
        val (thermal, flags, text) = environment.snapshot()
        return EngineConfig(
            platform = Eh.PLATFORM_ANDROID,
            deviceClass = if (tablet) Eh.DEVICE_TABLET else Eh.DEVICE_PHONE,
            flags = if (diagnostics) Eh.FLAG_DEV_DIAGNOSTICS else 0,
            build = PackageInfoCompat.getLongVersionCode(info),
            dataDir = filesDir.absolutePath,
            appVersion = (info.versionName ?: "0").take(32),
            osVersion = "Android ${Build.VERSION.RELEASE}".take(32),
            deviceModel = Build.MODEL.take(64),
            locale = Locale.getDefault().toLanguageTag().take(35),
            modulesJson = registry.modulesJson,
            labRequest = intent?.getStringExtra(EXTRA_LAB),
            labDir = getExternalFilesDir(null)?.let { File(it, "engine-lab").absolutePath },
            thermal = thermal,
            environmentFlags = flags,
            textScalePercent = text,
        )
    }

    // ---- host reports -------------------------------------------------------------------------

    private val hostListener = object : EngineHost.Listener {
        override fun onHostState(flags: Int) {
            backCallback.isEnabled = flags and Eh.STATE_WANTS_BACK != 0
            if (flags and Eh.STATE_KEEP_SCREEN_ON != 0) {
                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            } else {
                window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
            if (flags and Eh.STATE_PRESENTED != 0 && cover.visibility == View.VISIBLE && !coverHidePending) {
                // The surface's buffer and the window's buffer reach the screen separately: an
                // immediate hide could show the previous frame for an instant.
                coverHidePending = true
                cover.postDelayed(hideCover, 100)
            }
        }

        override fun onFrameRate(minHz: Float, maxHz: Float, preferredHz: Float) {
            this@EngineActivity.preferredHz = preferredHz
            Log.i(TAG, "setFrameRate $preferredHz")
            framesWanted = minHz > 0f || maxHz > 0f || preferredHz > 0f
            applyFrameRate()
            if (framesWanted) {
                scheduleFrame()
            } else {
                Choreographer.getInstance().removeFrameCallback(frameCallback)
                framePosted = false
            }
        }

        override fun onFault(code: String, message: String, recoveryOptions: Int) {
            backCallback.isEnabled = false
            faultView.show(code, message, recoveryOptions)
        }
    }

    private fun restart() {
        faultView.hide()
        host.restart()
        showCover() // after restart(): closing the old host can still send host states
    }

    private fun showCover() {
        cover.removeCallbacks(hideCover)
        coverHidePending = false
        cover.setBackgroundResource(R.drawable.engine_cover)
        cover.visibility = View.VISIBLE
    }

    /** F4: the fault screen stays; the chooser opens over it. */
    private fun exportSaves() {
        host.exportSaves(this)
    }

    /** F4: the slots move to `saves/backup-N/` and a fresh game runs behind the hidden screen. */
    private fun startNew() {
        if (host.startNew()) faultView.hide()
    }

    private fun scheduleFrame() {
        if (framesWanted && started && !framePosted) {
            framePosted = true
            Choreographer.getInstance().postFrameCallback(frameCallback)
        }
    }

    /** C4: `Surface.setFrameRate(preferred)` on API 30 and later. */
    private fun applyFrameRate() {
        val surface = surfaceView.holder.surface
        if (Build.VERSION.SDK_INT >= 30 && preferredHz > 0f && surface.isValid) {
            surface.setFrameRate(preferredHz, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
        }
    }

    private fun reportInsets(insets: WindowInsetsCompat, width: Int, height: Int) {
        val safe = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
        val gesture = insets.getInsets(WindowInsetsCompat.Type.systemGestures())
        // The first dispatch can come before layout: the screen bounds the values until then.
        val maxX = if (width > 0) width else resources.displayMetrics.widthPixels
        val maxY = if (height > 0) height else resources.displayMetrics.heightPixels
        fun pack(left: Int, top: Int, right: Int, bottom: Int) = floatArrayOf(
            left.coerceIn(0, maxX).toFloat(),
            top.coerceIn(0, maxY).toFloat(),
            right.coerceIn(0, maxX).toFloat(),
            bottom.coerceIn(0, maxY).toFloat(),
        )
        host.insets(
            pack(safe.left, safe.top, safe.right, safe.bottom),
            pack(gesture.left, gesture.top, gesture.right, gesture.bottom),
        )
    }

    // ---- surface (A8, J6) ---------------------------------------------------------------------

    private val surfaceCallback = object : SurfaceHolder.Callback {
        override fun surfaceCreated(holder: SurfaceHolder) = applyFrameRate()

        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
            val scale = resources.displayMetrics.density
            host.attachSurface(holder.surface, width, height, scale)
            applyFrameRate()
        }

        /** Returns only after the engine released the window (J6). */
        override fun surfaceDestroyed(holder: SurfaceHolder) = host.detachSurface()
    }

    // ---- touch (U1) ---------------------------------------------------------------------------

    @SuppressLint("ClickableViewAccessibility")
    private fun touch(event: MotionEvent): Boolean {
        val index = event.actionIndex
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> pointer(event, index, Eh.TOUCH_STARTED)
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> pointer(event, index, Eh.TOUCH_ENDED)
            MotionEvent.ACTION_MOVE -> for (i in 0 until event.pointerCount) pointer(event, i, Eh.TOUCH_MOVED)
            MotionEvent.ACTION_CANCEL -> for (i in 0 until event.pointerCount) pointer(event, i, Eh.TOUCH_CANCELLED)
        }
        return true
    }

    /** Surface pixels: the view is the surface, at the window origin. */
    private fun pointer(event: MotionEvent, index: Int, phase: Int) {
        host.touch(event.getPointerId(index).toLong(), phase, event.getX(index), event.getY(index))
    }

    // ---- lifecycle (L1) -----------------------------------------------------------------------

    override fun onStart() {
        super.onStart()
        started = true
        host.lifecycle(Eh.INACTIVE)
        registry.osState(Eh.INACTIVE)
        environment.start()
        clock.start()
        audio.start()
        scheduleFrame()
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        if (hasWindowFocus()) active()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) hideStatusBar()
        if (!resumed) return
        if (hasFocus) active() else inactive()
    }

    override fun onPause() {
        resumed = false
        inactive()
        super.onPause()
    }

    override fun onStop() {
        started = false
        Choreographer.getInstance().removeFrameCallback(frameCallback)
        framePosted = false
        host.lifecycle(Eh.BACKGROUND)
        registry.osState(Eh.BACKGROUND)
        audio.stop()
        clock.stop()
        environment.stop()
        super.onStop()
    }

    private fun active() {
        host.lifecycle(Eh.ACTIVE)
        registry.osState(Eh.ACTIVE)
        audio.request()
        scheduleFrame()
    }

    private fun inactive() {
        host.lifecycle(Eh.INACTIVE)
        registry.osState(Eh.INACTIVE)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        registry.onNewIntent(intent)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        environment.refresh()
        // A density change alters the layout scale of the unchanged surface.
        if (surfaceView.width > 0 && surfaceView.height > 0) {
            host.resize(surfaceView.width, surfaceView.height, resources.displayMetrics.density)
        }
    }

    @Suppress("OVERRIDE_DEPRECATION", "DEPRECATION")
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        // API 34 and later send no COMPLETE or RUNNING_* level, and BACKGROUND alone is not
        // pressure: it arrives for any app that moved to the LRU list.
        when {
            level >= ComponentCallbacks2.TRIM_MEMORY_COMPLETE ||
                level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL ||
                (level >= ComponentCallbacks2.TRIM_MEMORY_BACKGROUND && lowMemory()) ->
                host.memoryWarning(Eh.MEMORY_CRITICAL)
            level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW -> host.memoryWarning(Eh.MEMORY_LOW)
        }
    }

    private fun lowMemory(): Boolean {
        val info = ActivityManager.MemoryInfo()
        getSystemService(ActivityManager::class.java).getMemoryInfo(info)
        return info.lowMemory
    }

    override fun onDestroy() {
        Choreographer.getInstance().removeFrameCallback(frameCallback)
        host.close()
        super.onDestroy()
    }

    private companion object {
        const val TAG = "EngineActivity"
        const val EXTRA_LAB = "engine.lab"
        const val META_DEV_DIAGNOSTICS = "engine.dev_diagnostics"
    }
}
