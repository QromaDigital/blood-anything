package bloodanything;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;
import java.io.File;
import java.io.PrintWriter;
import java.io.StringWriter;

/** Runs the driver inside an app, where Android loads the port as it does in the one that ships it. */
public final class BloodAnythingRunner extends Instrumentation {
    private Bundle options;

    @Override
    public void onCreate(Bundle options) {
        super.onCreate(options);
        this.options = options;
        start();
    }

    @Override
    public void onStart() {
        Bundle result = new Bundle();
        try {
            // The driver reads these as its class loads.
            for (String key : new String[] {"messages", "keyorder"}) {
                String value = options.getString(key);
                if (value != null) {
                    System.setProperty("blood-anything." + key, value);
                }
            }
            File out = new File(getContext().getExternalFilesDir(null), "diff.json");
            result.putString("out", out.getPath());
            BloodAnythingDriver.main(
                    new String[] {"diff", options.getString("targets"), options.getString("cases"), out.getPath(), "0"});
            finish(Activity.RESULT_OK, result);
        } catch (Throwable e) {
            StringWriter trace = new StringWriter();
            e.printStackTrace(new PrintWriter(trace));
            result.putString("error", trace.toString());
            finish(Activity.RESULT_CANCELED, result);
        }
    }
}
