Standalone Nashorn for E-Sys versions whose JRE no longer has Java's own JavaScript runner
(Java 15+, e.g. E-Sys 26.10 on Java 17).

Put these jars here (OpenLauncher picks them up automatically and starts E-Sys through
org.openjdk.nashorn.tools.Shell instead of jdk.nashorn.tools.Shell):

  nashorn-core-15.6.jar      https://repo1.maven.org/maven2/org/openjdk/nashorn/nashorn-core/15.6/
  asm-9.8.jar                https://repo1.maven.org/maven2/org/ow2/asm/asm/9.8/
  asm-commons-9.8.jar        https://repo1.maven.org/maven2/org/ow2/asm/asm-commons/9.8/
  asm-tree-9.8.jar           https://repo1.maven.org/maven2/org/ow2/asm/asm-tree/9.8/
  asm-util-9.8.jar           https://repo1.maven.org/maven2/org/ow2/asm/asm-util/9.8/
  asm-analysis-9.8.jar       https://repo1.maven.org/maven2/org/ow2/asm/asm-analysis/9.8/

Nashorn is GPL-2.0 with the Classpath Exception; ASM is BSD-3-Clause. The jars are not part of
this repository (see .gitignore) - download them yourself. E-Sys versions with Java 14 or older
need none of this and don't look in this folder.
