#if defined(GLES2_RENDERER)
#define texture texture2D
#define FRAG_COLOR gl_FragColor

varying highp vec2 texCoords;

uniform mediump float opacity;
uniform mediump float windowOpacity;
#else
in vec2 texCoords;

out vec4 color;
#define FRAG_COLOR color

uniform float opacity;
uniform float windowOpacity;
#endif

uniform sampler2D image;

void main() {
    // Premultiplied by its own alpha.
    FRAG_COLOR = texture(image, texCoords) * opacity;

    // What is behind is premultiplied by the opacity of the window, and its alpha stays. So alpha
    // here is only for how much of what is behind is left.
    FRAG_COLOR.rgb *= windowOpacity;
}
