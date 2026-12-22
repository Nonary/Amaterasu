// Fullscreen motion workload for a named KWin virtual output. No capture or input injection.
#include <QElapsedTimer>
#include <QGuiApplication>
#include <QOpenGLFunctions>
#include <QOpenGLShaderProgram>
#include <QOpenGLWindow>
#include <QScreen>
#include <QSurfaceFormat>
#include <QTimer>
#include <cstdio>

class Motion final : public QOpenGLWindow, protected QOpenGLFunctions {
    QOpenGLShaderProgram shader;
    GLuint buffer = 0;
    unsigned frame = 0;
    QElapsedTimer elapsed;

    void initializeGL() override {
        initializeOpenGLFunctions();
        const char *vertex = "attribute vec2 p; void main() { gl_Position = vec4(p, 0., 1.); }";
        const char *fragment = R"(
#ifdef GL_ES
precision highp float;
#endif
uniform float frame;
void main() {
    vec2 p = gl_FragCoord.xy + vec2(frame * 7., frame * 3.);
    vec2 cell = floor(p / 6.);
    float n = fract(sin(dot(cell, vec2(12.9898, 78.233))) * 43758.5453);
    vec3 color = .5 + .45 * cos(p.x * .024 + p.y * .011 + vec3(0., 2., 4.) + n * 2.);
    gl_FragColor = vec4(color, 1.);
})";
        if (!shader.addShaderFromSourceCode(QOpenGLShader::Vertex, vertex) ||
            !shader.addShaderFromSourceCode(QOpenGLShader::Fragment, fragment) ||
            !shader.link() || !shader.bind()) {
            std::fprintf(stderr, "Could not build the motion shader: %s\n", qPrintable(shader.log()));
            QCoreApplication::exit(1);
            return;
        }
        const GLfloat triangle[] = {-1, -1, 3, -1, -1, 3};
        glGenBuffers(1, &buffer);
        glBindBuffer(GL_ARRAY_BUFFER, buffer);
        glBufferData(GL_ARRAY_BUFFER, sizeof triangle, triangle, GL_STATIC_DRAW);
        const auto position = static_cast<GLuint>(shader.attributeLocation("p"));
        glEnableVertexAttribArray(position);
        glVertexAttribPointer(position, 2, GL_FLOAT, GL_FALSE, 0, nullptr);
        elapsed.start();
    }

    void paintGL() override {
        if (!buffer) return;
        shader.setUniformValue("frame", static_cast<float>(frame % 4000));
        glDrawArrays(GL_TRIANGLES, 0, 3);
        if (++frame % 240 == 0)
            std::fprintf(stderr, "pattern draws: %u, elapsed ms: %lld\n", frame,
                         static_cast<long long>(elapsed.elapsed()));
        update();
    }
};

int main(int argc, char **argv) {
    QSurfaceFormat format;
    format.setSwapInterval(1);
    QSurfaceFormat::setDefaultFormat(format);
    QGuiApplication app(argc, argv);
    const auto args = app.arguments();
    bool ok = false;
    const int seconds = args.value(2).toInt(&ok);
    if (args.size() != 3 || !args[1].startsWith("Virtual-") || !ok || seconds < 1 || seconds > 600) {
        std::fprintf(stderr, "Usage: motion Virtual-N SECONDS (1..600)\n");
        return 2;
    }
    QScreen *target = nullptr;
    for (auto *screen : app.screens()) {
        if (screen->name() != args[1]) continue;
        if (target) return 2;
        target = screen;
    }
    if (!target) {
        std::fprintf(stderr, "Requested virtual output is not active\n");
        return 2;
    }
    Motion window;
    window.setTitle("Vibeshine pacing test");
    window.setScreen(target);
    QObject::connect(&app, &QGuiApplication::screenRemoved, &app, [target](QScreen *screen) {
        if (screen == target) QCoreApplication::exit(2);
    });
    window.showFullScreen();
    QTimer::singleShot(seconds * 1000, &app, &QCoreApplication::quit);
    return app.exec();
}
