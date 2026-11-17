package engine.modules.lab

import android.app.Activity
import android.graphics.Color
import android.os.Bundle
import android.view.Gravity
import android.widget.TextView

/** The full-screen stand-in for an ad: a plain view the proxy holds, rewards and finishes. */
class OverlayActivity : Activity() {
    private var reported = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(TextView(this).apply {
            text = "lab overlay"
            setTextColor(Color.WHITE)
            gravity = Gravity.CENTER
            setBackgroundColor(Color.rgb(20, 26, 41))
        })
    }

    override fun onResume() {
        super.onResume()
        if (reported) return
        reported = true
        OverlayProxy.resumed(this)
    }
}
