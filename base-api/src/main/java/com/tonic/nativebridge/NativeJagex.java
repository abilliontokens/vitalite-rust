package com.tonic.nativebridge;

public final class NativeJagex {
    private NativeJagex() {
    }

    /**
     * Opens an auth client against {@code baseUrl} (forced to end in {@code /}, as the
     * {@code JagexAuthClient} constructor leaves it), with its own cookie jar. The proxies
     * are the JVM's {@code http.proxyHost}/{@code https.proxyHost} selection read by the
     * caller: a null host means no proxy for that scheme, and the {@code nonProxyHosts}
     * values are that scheme's pattern text (null keeps the JDK default). The app's own
     * SOCKS proxy is not passed: JDK 11's {@code HttpClient} never uses it on this path.
     *
     * @param baseUrl          the service's base URL
     * @param httpProxyHost    the {@code http.proxyHost} property, or null
     * @param httpProxyPort    the {@code http.proxyPort} property (80 when absent or invalid)
     * @param httpsProxyHost   the {@code https.proxyHost} property, or null
     * @param httpsProxyPort   the {@code https.proxyPort} property (80 when absent or invalid)
     * @param httpNonProxyHosts  the {@code http.nonProxyHosts} property, or null for the JDK default
     * @param httpsNonProxyHosts the {@code https.nonProxyHosts} property, or null for the JDK default
     * @return a handle for {@link #createSession(long, String)} and {@link #listCharacters(long, String)}
     */
    public static native long authClientNew(String baseUrl, String httpProxyHost, int httpProxyPort,
            String httpsProxyHost, int httpsProxyPort, String httpNonProxyHosts, String httpsNonProxyHosts);

    /**
     * Frees an auth client opened by {@link #authClientNew}.
     *
     * @param handle the client handle
     */
    public static native void authClientClose(long handle);

    /**
     * Exchanges an id token for a game session id, as {@code JagexAuthClient.createSession}
     * does. An exception the original lets escape (for example an
     * {@code IllegalStateException} from a malformed reply field) is thrown to the caller.
     *
     * @param handle  the client handle
     * @param idToken the id token the browser sign-in returned, or null
     * @return {@code {"", sessionId}} on success, or {@code {kind, httpStatus, detail}} where
     * kind is {@code REJECTED}, {@code UNREACHABLE} (detail carries the failure's detail) or
     * {@code CLOUDFLARE}
     */
    public static native String[] createSession(long handle, String idToken);

    /**
     * Lists a game session's characters, as {@code JagexAuthClient.listCharacters} does.
     *
     * @param handle    the client handle
     * @param sessionId the session id, or null
     * @return {@code {"", name, id, name, id, ...}} on success (a name may be null), or the
     * error triple {@link #createSession(long, String)} returns
     */
    public static native String[] listCharacters(long handle, String sessionId);

    /**
     * The authorize URL for a sign-in's state and nonce, as {@code JagexLogin} builds it.
     *
     * @param state the state token
     * @param nonce the nonce token
     * @return the URL the browser signs in at
     */
    public static native String buildAuthorizeUrl(String state, String nonce);

    /**
     * {@code numBytes} random bytes as base64url without padding, as
     * {@code JagexLogin.randomToken} returns them.
     *
     * @param numBytes how many random bytes to encode
     * @return the token text
     */
    public static native String randomToken(int numBytes);

    /**
     * Binds a sign-in's loopback listener and returns its handle. A port already in use
     * throws {@code java.net.BindException}; a port outside {@code 0..=65535} throws
     * {@code IllegalArgumentException}, as {@code JagexLogin.await}'s bind does.
     *
     * @param port  the loopback port
     * @param state the expected state token
     * @return a handle for {@link #loginPoll(long, long)}
     */
    public static native long loginNew(int port, String state) throws java.net.BindException;

    /**
     * Serves loopback connections until the sign-in comes back, the connection budget or
     * {@code timeoutMs} runs out, or the sign-in is cancelled. Blocks the calling thread.
     *
     * @param handle    the sign-in handle
     * @param timeoutMs how long to wait, from this call
     * @return {@code {"", idToken}} on success, or {@code {kindName, "", message}} where
     * kindName is a {@code JagexLoginException.Kind} name
     */
    public static native String[] loginPoll(long handle, long timeoutMs);

    /**
     * Ends a running {@link #loginPoll(long, long)} from another thread: its blocked accept
     * ends promptly and the poll reports {@code CANCELLED}.
     *
     * @param handle the sign-in handle
     */
    public static native void loginCancel(long handle);

    /**
     * Frees a sign-in opened by {@link #loginNew(int, String)}.
     *
     * @param handle the sign-in handle
     */
    public static native void loginClose(long handle);
}
