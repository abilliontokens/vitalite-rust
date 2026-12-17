package com.tonic.vitalite;

import com.google.gson.Gson;
import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.tonic.Logger;
import com.tonic.Static;
import com.tonic.VitaLiteOptions;
import com.tonic.injector.Injector;
import com.tonic.injector.RLInjector;
import com.tonic.injector.util.InjectionFailures;
import com.tonic.model.Libs;
import com.tonic.patch.PatchGenerator;
import com.tonic.runelite.Install;
import com.tonic.runelite.jvm.JvmParams;
import com.tonic.services.AutoLogin;
import com.tonic.services.CatFacts;
import com.tonic.services.HeapTrim;
import com.tonic.services.WorldSetter;
import com.tonic.services.proxy.ProxyManager;
import com.tonic.util.MappingProvider;
import com.tonic.util.asm.SignerMapper;

import java.net.InetSocketAddress;
import java.net.URL;
import java.nio.file.Files;

/**
 * Entry points invoked by the native {@code vitalite} executable once HotSpot is created.
 * Splits startup into {@link #begin}, {@link #prepare}, and {@link #start} so Rust owns
 * repository updates, artifact loading, signer scanning, bytecode patching, and the ready signal.
 */
public final class HostedMain {
    private static final Gson GSON = new Gson();

    private HostedMain() {
    }

    public static String begin(String[] args) throws Exception {
        if ("java".equals(System.getProperty("vitalite.startup"))) {
            Main.legacy(args);
            return null;
        }

        VitaLiteOptions optionsParser = Static.getCliArgs();
        String[] passthru = optionsParser.parse(args);
        optionsParser._checkAudio();
        if (!optionsParser.isSafeLaunch()) {
            System.err.println("Safe launch not satisfied, VitaLite will not start.");
            System.exit(0);
        }
        if (optionsParser.getProxy() != null) {
            ProxyManager.process(optionsParser.getProxy());
        }
        if (optionsParser.getLegacyLogin() != null) {
            AutoLogin.setCredentials(optionsParser.getLegacyLogin());
        }
        if (optionsParser.getJagexLogin() != null) {
            AutoLogin.setCredentials(optionsParser.getJagexLogin());
        }
        if (optionsParser.getTargetBootstrap() != null) {
            System.setProperty("forced.runelite.version", optionsParser.getTargetBootstrap());
        }
        if (optionsParser.getWorld() > 0) {
            WorldSetter.setWorld(optionsParser.getWorld());
        }
        Files.createDirectories(Main.REPOSITORY_DIR);
        JvmParams.set();

        JsonObject handoff = new JsonObject();
        JsonArray pt = new JsonArray();
        for (String arg : passthru) {
            pt.add(arg);
        }
        handoff.add("passthru", pt);
        handoff.addProperty("launcherPort", optionsParser.getPort());
        handoff.addProperty("runInjector", optionsParser.isRunInjector());
        handoff.addProperty("rlVersion", System.getProperty("forced.runelite.version"));
        handoff.addProperty("proxy", optionsParser.getProxy());
        handoff.addProperty("targetBootstrap", optionsParser.getTargetBootstrap());
        handoff.addProperty("launcherVersion", System.getProperty("runelite.launcher.version"));
        return GSON.toJson(handoff);
    }

    public static int prepare(
            String[] jarUrls,
            String[] rlNames,
            byte[][] rlBytes,
            String[] gpNames,
            byte[][] gpBytes,
            String[] certClasses,
            String[] certJarUrls,
            int[] certCounts,
            byte[][] certDers,
            String[] signerBlacklist,
            boolean runInjector,
            String port) throws Exception {
        URL[] urls = new URL[jarUrls.length];
        for (int i = 0; i < jarUrls.length; i++) {
            urls[i] = new URL(jarUrls[i]);
        }
        Main.URLS = urls;
        Main.LIBS = Libs.fromHosted(rlNames, rlBytes, gpNames, gpBytes, certClasses, certJarUrls, certCounts, certDers);
        SignerMapper.installBlacklist(signerBlacklist);
        Main.loadClassLoader();

        if (runInjector) {
            PatchGenerator.enableCapture();
            Injector.patch();
            RLInjector.patch();
            InjectionFailures.throwIfAny();
            try {
                String resourcesPath = "src/main/resources";
                PatchGenerator.writePatchesZip(resourcesPath);
                System.out.println("[Main] Patch generation complete: " + PatchGenerator.getStatistics());
            } catch (Exception e) {
                System.err.println("[Main] Failed to write patches.zip: " + e.getMessage());
                e.printStackTrace();
            }
        }

        MappingProvider.getMappings().clear();
        if (port == null) {
            return -1;
        }
        int value = Integer.parseInt(port);
        InetSocketAddress.createUnresolved("localhost", value);
        return value;
    }

    public static void start(String[] passthruArgs) throws Exception {
        Main.CLASSLOADER.launch(passthruArgs);
        Install.install();
        HeapTrim.schedule();
        Logger.norm("VitaLite started. - Did you know... " + CatFacts.get(-1));
    }

    public static void showUpdateAvailableDialog(String current, String target, boolean vita) {
        SelfUpdate.showUpdateAvailableDialog(current, target, vita);
    }

    public static void showWaitForUpdateDialog(String rlVersion) {
        SelfUpdate.showWaitForUpdateDialog(rlVersion);
    }

    public static void showOutOfDateDialog() {
        SelfUpdate.showOutOfDateDialog();
    }
}
