import com.tonic.model.DeviceID;
import com.tonic.nativebridge.NativeIdentity;

/**
 * Local-only corpus check for the {@code device-id} unit: whether the native probe answers the same device id as
 * the Java probe on this machine. Prints only the verdict ({@code EQUAL}, {@code DIFFER} or {@code SKIP} when the
 * natives are not bound) and the OS number: never the id itself, which is a machine identifier.
 */
public final class DeviceIdProbe {
    private DeviceIdProbe() {
    }

    public static void main(String[] args) {
        int osType = osType();
        String javaId;
        try {
            System.setProperty("vitalite.unit.device-id", "java");
            javaId = DeviceID.vanillaGetDeviceID(osType);
        } finally {
            System.clearProperty("vitalite.unit.device-id");
        }
        String nativeId;
        try {
            // a direct call first: if the natives are not bound this throws instead of silently taking the Java path
            NativeIdentity.vanillaGetDeviceID(osType);
            nativeId = DeviceID.vanillaGetDeviceID(osType);
        } catch (UnsatisfiedLinkError e) {
            System.out.println("device-id probe os=" + osType + ": SKIP (natives not bound)");
            return;
        }
        System.out.println("device-id probe os=" + osType + ": " + (javaId.equals(nativeId) ? "EQUAL" : "DIFFER"));
    }

    /** The OS numbers of {@code com.tonic.plugins.profiles.util.OS}: 1 Windows, 2 macOS, 3 Linux, 4 unknown. */
    private static int osType() {
        String os = System.getProperty("os.name").toLowerCase();
        if (os.contains("win")) {
            return 1;
        } else if (os.contains("mac") || os.contains("darwin")) {
            return 2;
        } else if (os.contains("nix") || os.contains("nux") || os.contains("aix")) {
            return 3;
        }
        return 4;
    }
}
