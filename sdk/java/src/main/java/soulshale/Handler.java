package soulshale;

/**
 * A handler of an event: it may change the record (cancel it, set its plain fields), which the
 * layer then takes over.
 */
@FunctionalInterface
public interface Handler<T> {
    void handle(T event) throws Exception;
}
