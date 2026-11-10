package engine.host

import android.content.Context
import android.graphics.Color
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

/**
 * F1, F2: the native fault screen. The shell never calls `exit()`; Restart is `engine_host_destroy`
 * then `engine_host_prepare` with the same configuration. MH-07 adds Export saves and Start new.
 */
class FaultView(context: Context, private val onRestart: () -> Unit) : LinearLayout(context) {
    private val title = TextView(context)
    private val detail = TextView(context)
    private val restart = Button(context)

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
        restart.text = "Restart"
        restart.setOnClickListener { onRestart() }
        addView(title)
        addView(detail)
        addView(restart)
        visibility = View.GONE
        // The surface behind must not receive touches meant for the screen.
        isClickable = true
    }

    /** Shows the fault `code` ("panic", "runtime_error", "device_lost", "restore_failed", "prepare"). */
    fun show(code: String, message: String, restartable: Boolean) {
        title.text = when (code) {
            "prepare" -> "This game cannot start"
            "restore_failed" -> "Your saved game could not be restored"
            else -> "The game stopped unexpectedly"
        }
        detail.text = if (message.isEmpty()) code else "$code: $message"
        restart.visibility = if (restartable) View.VISIBLE else View.GONE
        visibility = View.VISIBLE
    }

    fun hide() {
        visibility = View.GONE
    }
}
