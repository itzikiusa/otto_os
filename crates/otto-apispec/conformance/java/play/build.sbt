name := "workshop"
scalaVersion := "3.3.9"

lazy val root = (project in file(".")).enablePlugins(PlayJava)

libraryDependencies += guice
javacOptions += "-parameters"
