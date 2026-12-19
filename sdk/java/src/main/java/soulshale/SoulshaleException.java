package soulshale;

/**
 * A failed call of the plugin API, or the failure a plugin answers: a status code
 * ({@code Abi.Status}) and the reason.
 */
public final class SoulshaleException extends RuntimeException {
    private final int code;

    /** A failure with a status code. */
    public SoulshaleException(int code, String message) {
        super(message);
        this.code = code;
    }

    /** The status code. */
    public int code() {
        return code;
    }
}
