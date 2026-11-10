package engine.host

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.database.ContentObserver
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import androidx.annotation.RequiresApi
import androidx.core.content.ContextCompat

/** A protected system broadcast needs no export flag before API 33 and `RECEIVER_NOT_EXPORTED` after. */
private fun Context.listen(receiver: BroadcastReceiver, filter: IntentFilter) {
    if (Build.VERSION.SDK_INT >= 33) {
        registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
    } else {
        registerReceiver(receiver, filter)
    }
}

/**
 * E1: thermal state, battery saver, "remove animations" and font scale as `EhEnvironment`. Reports
 * a change only when the triple differs from the last one reported.
 */
internal class EnvironmentObserver(
    private val context: Context,
    private val onChange: (thermal: Int, flags: Int, textScalePercent: Int) -> Unit,
) {
    private val power = context.getSystemService(Context.POWER_SERVICE) as PowerManager
    private val main = Handler(Looper.getMainLooper())
    private var thermal = Eh.THERMAL_NOMINAL
    private var reported: Triple<Int, Int, Int>? = null

    private val thermalWatch: ThermalWatch? = if (Build.VERSION.SDK_INT >= 29) {
        ThermalWatch(context, power) { status ->
            thermal = mapThermal(status)
            publish()
        }
    } else {
        null
    }

    private val powerSave = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = publish()
    }

    private val animations = object : ContentObserver(main) {
        override fun onChange(selfChange: Boolean) = publish()
    }

    fun snapshot(): Triple<Int, Int, Int> {
        var flags = 0
        if (power.isPowerSaveMode) flags = flags or Eh.ENV_LOW_POWER
        val scale = Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        if (scale == 0f) flags = flags or Eh.ENV_REDUCE_MOTION
        val text = Math.round(context.resources.configuration.fontScale * 100f).coerceIn(50, 400)
        return Triple(thermal, flags, text)
    }

    private fun publish() {
        val now = snapshot()
        if (now != reported) {
            reported = now
            onChange(now.first, now.second, now.third)
        }
    }

    /** Marks the current values as already sent (they were part of the configuration). */
    fun baseline() {
        thermalWatch?.let { thermal = mapThermal(it.current()) }
        reported = snapshot()
    }

    fun start() {
        context.listen(powerSave, IntentFilter(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED))
        context.contentResolver.registerContentObserver(
            Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE),
            false,
            animations,
        )
        thermalWatch?.let {
            it.start()
            thermal = mapThermal(it.current())
        }
        publish()
    }

    fun stop() {
        runCatching { context.unregisterReceiver(powerSave) }
        context.contentResolver.unregisterContentObserver(animations)
        thermalWatch?.stop()
    }

    /** The configuration changed (font scale): report if the triple changed. */
    fun refresh() = publish()

    companion object {
        /** E1: NONE and LIGHT are nominal, MODERATE fair, SEVERE serious, CRITICAL and above critical. */
        fun mapThermal(status: Int): Int = when {
            status <= 1 -> Eh.THERMAL_NOMINAL
            status == 2 -> Eh.THERMAL_FAIR
            status == 3 -> Eh.THERMAL_SERIOUS
            else -> Eh.THERMAL_CRITICAL
        }
    }
}

/** `PowerManager` thermal status, which exists from API 29. */
@RequiresApi(29)
private class ThermalWatch(
    private val context: Context,
    private val power: PowerManager,
    onStatus: (Int) -> Unit,
) {
    private val listener = PowerManager.OnThermalStatusChangedListener { status -> onStatus(status) }

    fun current(): Int = power.currentThermalStatus

    fun start() = power.addThermalStatusListener(ContextCompat.getMainExecutor(context), listener)

    fun stop() = power.removeThermalStatusListener(listener)
}

/** B6: the wall clock or the time zone changed. */
internal class ClockObserver(private val context: Context, private val onChange: () -> Unit) {
    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = onChange()
    }

    fun start() {
        val filter = IntentFilter(Intent.ACTION_TIME_CHANGED).apply { addAction(Intent.ACTION_TIMEZONE_CHANGED) }
        context.listen(receiver, filter)
    }

    fun stop() {
        runCatching { context.unregisterReceiver(receiver) }
    }
}

/** Audio focus (`USAGE_GAME`) and the noisy-route broadcast become `engine_host_audio` events. */
internal class AudioObserver(private val context: Context, private val onEvent: (Int) -> Unit) {
    private val manager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private var request: AudioFocusRequest? = null

    private val noisy = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = onEvent(Eh.AUDIO_ROUTE_CHANGED)
    }

    fun start() {
        context.listen(noisy, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
    }

    fun stop() {
        abandon()
        runCatching { context.unregisterReceiver(noisy) }
    }

    fun request() {
        if (request != null) return
        val built = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_GAME)
                    .setContentType(AudioAttributes.CONTENT_TYPE_UNKNOWN)
                    .build(),
            )
            .setOnAudioFocusChangeListener({ change ->
                when (change) {
                    AudioManager.AUDIOFOCUS_GAIN -> onEvent(Eh.AUDIO_RESUMED)
                    AudioManager.AUDIOFOCUS_LOSS, AudioManager.AUDIOFOCUS_LOSS_TRANSIENT ->
                        onEvent(Eh.AUDIO_INTERRUPTED)
                }
            }, Handler(Looper.getMainLooper()))
            .build()
        request = built
        manager.requestAudioFocus(built)
    }

    fun abandon() {
        request?.let { manager.abandonAudioFocusRequest(it) }
        request = null
    }
}
