package engine.host;

import android.app.Activity;
import android.app.Application;
import android.app.NativeActivity;
import android.graphics.Insets;
import android.os.Build;
import android.os.Bundle;
import android.view.DisplayCutout;
import android.view.View;
import android.view.WindowInsets;
import java.lang.ref.WeakReference;

/**
 * Host application of the v0 template. The activity stays {@code android.app.NativeActivity}
 * running the winit entry; this class gives the host a Java side: it reports the system-bar and
 * cutout insets to Rust (edge-to-edge is enforced at targetSdk 36, so the surface is full-bleed
 * and only the UI is padded) and starts the generated host modules.
 */
public final class EngineApplication extends Application {
    static {
        System.loadLibrary("engine_android");
    }

    /** Insets in physical pixels; the Rust side pads its UI by them. */
    private static native void nativeInsets(int left, int top, int right, int bottom);

    private WeakReference<Activity> attached = new WeakReference<>(null);

    @Override
    public void onCreate() {
        super.onCreate();
        registerActivityLifecycleCallbacks(new ActivityLifecycleCallbacks() {
            // API 29+; older systems attach on the first resume instead.
            @Override
            public void onActivityPostCreated(Activity activity, Bundle state) {
                attach(activity);
            }

            @Override
            public void onActivityResumed(Activity activity) {
                attach(activity);
            }

            @Override
            public void onActivityCreated(Activity activity, Bundle state) {}

            @Override
            public void onActivityStarted(Activity activity) {}

            @Override
            public void onActivityPaused(Activity activity) {}

            @Override
            public void onActivityStopped(Activity activity) {}

            @Override
            public void onActivitySaveInstanceState(Activity activity, Bundle state) {}

            @Override
            public void onActivityDestroyed(Activity activity) {}
        });
    }

    @SuppressWarnings("deprecation")
    private void attach(Activity activity) {
        if (!(activity instanceof NativeActivity) || attached.get() == activity) {
            return;
        }
        attached = new WeakReference<>(activity);
        View decor = activity.getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            activity.getWindow().setDecorFitsSystemWindows(false);
        } else {
            // Below API 35 the window is not edge-to-edge by default: make it so.
            decor.setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION);
        }
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            report(insets);
            return view.onApplyWindowInsets(insets);
        });
        decor.requestApplyInsets();
        EngineModules.start(activity);
    }

    @SuppressWarnings("deprecation")
    private static void report(WindowInsets insets) {
        int left;
        int top;
        int right;
        int bottom;
        if (Build.VERSION.SDK_INT >= 30) {
            Insets bars =
                    insets.getInsets(
                            WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            left = bars.left;
            top = bars.top;
            right = bars.right;
            bottom = bars.bottom;
        } else {
            left = insets.getSystemWindowInsetLeft();
            top = insets.getSystemWindowInsetTop();
            right = insets.getSystemWindowInsetRight();
            bottom = insets.getSystemWindowInsetBottom();
            DisplayCutout cutout = Build.VERSION.SDK_INT >= 28 ? insets.getDisplayCutout() : null;
            if (cutout != null) {
                left = Math.max(left, cutout.getSafeInsetLeft());
                top = Math.max(top, cutout.getSafeInsetTop());
                right = Math.max(right, cutout.getSafeInsetRight());
                bottom = Math.max(bottom, cutout.getSafeInsetBottom());
            }
        }
        nativeInsets(left, top, right, bottom);
    }
}
