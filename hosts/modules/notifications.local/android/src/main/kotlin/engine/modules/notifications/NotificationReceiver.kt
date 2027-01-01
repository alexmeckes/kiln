package engine.modules.notifications

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** The alarm, and the events after which it has to be armed again. No engine library is loaded. */
class NotificationReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = NotificationSchedule.run(context)
}
