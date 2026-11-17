package engine.host

import android.content.Context
import android.graphics.Color
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

/**
 * F1, F2, F4: the native fault screen. The shell never calls `exit()`. Retry (`RESTART`) is
 * `engine_host_destroy` then `engine_host_prepare` with the same configuration; Export save
 * (`EXPORT_SAVES`) and Start new (`START_NEW`) go through `engine_host_recover`. Each button is
 * shown only when the fault offers its option, and carries its recovery id as view tag and
 * content description (`engine.recovery.retry`, `engine.recovery.export`, `engine.recovery.start_new`).
 */
class FaultView(
    context: Context,
    private val onRestart: () -> Unit,
    private val onExport: () -> Unit,
    private val onStartNew: () -> Unit,
) : LinearLayout(context) {
    private val title = TextView(context)
    private val detail = TextView(context)
    private val retry = button("Retry", "engine.recovery.retry") { onRestart() }
    private val export = button("Export save", "engine.recovery.export") { onExport() }
    private val startNew = button("Start new", "engine.recovery.start_new") { onStartNew() }

    init {
        orientation = VERTICAL
        gravity = Gravity.CENTER
        setBackgroundColor(Color.BLACK)
        val pad = (24 * resources.displayMetrics.density).toInt()
        setPadding(pad, pad, pad, pad)
        title.apply {
            setTextColor(Color.WHITE)
            textSize = 20f
            gravity = Gravity.CENTER
        }
        detail.apply {
            setTextColor(Color.LTGRAY)
            textSize = 14f
            gravity = Gravity.CENTER
        }
        addView(title)
        addView(detail)
        addView(retry)
        addView(export)
        addView(startNew)
        visibility = View.GONE
        // The surface behind must not receive touches meant for the screen.
        isClickable = true
    }

    private fun button(label: String, id: String, onClick: () -> Unit) = Button(context).apply {
        text = label
        tag = id
        contentDescription = id
        setOnClickListener { onClick() }
    }

    /**
     * Shows the fault `code` ("panic", "runtime_error", "device_lost", "restore_failed", "prepare")
     * with the buttons of [recoveryOptions] (`Eh.RECOVERY_*` bits).
     */
    fun show(code: String, message: String, recoveryOptions: Int) {
        title.text = when (code) {
            "prepare" -> "This game cannot start"
            "restore_failed" -> "Your saved game could not be restored"
            else -> "The game stopped unexpectedly"
        }
        detail.text = if (message.isEmpty()) code else "$code: $message"
        retry.visibility = shownIf(recoveryOptions and Eh.RECOVERY_RESTART != 0)
        export.visibility = shownIf(recoveryOptions and Eh.RECOVERY_EXPORT_SAVES != 0)
        startNew.visibility = shownIf(recoveryOptions and Eh.RECOVERY_START_NEW != 0)
        visibility = View.VISIBLE
    }

    private fun shownIf(shown: Boolean) = if (shown) View.VISIBLE else View.GONE

    fun hide() {
        visibility = View.GONE
    }
}
