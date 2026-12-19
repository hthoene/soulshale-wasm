// A plugin in Java as a WebAssembly component: greets players when they join and answers
// /hello. Build it with `gradle soulshalePlugin` (needs the soulshale-wasm tool, see
// sdk/java/soulshale.gradle); the plugin is build/soulshale/hello-java.wasm.
plugins {
    java
    id("org.teavm") version "0.17.1"
}

repositories {
    mavenCentral()
}

apply(from = "../../sdk/java/soulshale.gradle")
