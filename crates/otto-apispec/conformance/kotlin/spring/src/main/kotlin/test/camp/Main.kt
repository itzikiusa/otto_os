package test.camp

import org.springframework.boot.autoconfigure.SpringBootApplication
import org.springframework.boot.runApplication

const val PITCHES = "/pitches"

@SpringBootApplication
class CampApplication

fun main(args: Array<String>) {
    runApplication<CampApplication>(*args)
}
