"""A still ink landscape with windblown cherry blossom, mist and distant birds."""
import math

import cairo
from gi.repository import Gdk, GdkPixbuf

# Painting coordinates keep the wind, branch tips and mountain silhouettes
# aligned when the window changes size. Each petal has its own flight and rest.
# origin x/y, travel x/y, lift, length, flight, interval, offset
FLIGHTS = (
    (238, 405, 765, 240, 125, 34, 12.8, 18.4,  3.1),
    (253, 413, 740, 335, 165, 20, 14.1, 18.4,  2.3),
    (165, 213, 822, 340,  45, 19, 16.0, 21.2, 10.3),
    (180, 160, 810, 387,  55, 12, 18.2, 21.2, 11.1),
    (272, 526, 618, 307, 128, 42,  9.8, 16.0,  6.7),
    (300, 545, 708, 277, 135, 25, 13.2, 19.1,  7.9),
    (168, 350, 830, 312, 140, 27, 14.5, 20.4, 17.2),
    (361, 638, 634, 190, 109, 32, 10.6, 15.5, 12.2),
    (174, 240, 828, 299,  83, 16, 15.4, 20.4,  0.8),
)
# Small regions of pigment from three different blossoms in landscape.jpg.
WASHES = ((262, 519), (212, 383), (82, 265))


def smooth(t):
    t = max(0., min(t, 1.))
    return t*t*(3-2*t)


def petal(ctx, painting, index, angle, roll, length):
    """Turn a gently cupped, notched petal around its long axis."""
    ctx.save()
    ctx.rotate(angle)
    ctx.scale(length, length)
    turn, curl = math.cos(roll), math.sin(roll)
    bend = .17*curl
    # Vary the outer contour, with one shoulder taller and the tip off-axis.
    left = -(.33 + .022*(index % 3))*turn
    right = (.37 - .021*(index % 2))*turn
    notch = .024*turn
    ctx.move_to(0, .49)
    ctx.curve_to(left*.80+bend, .21, left*1.44+.8*bend, -.20, left*.71, -.43)
    ctx.curve_to(left*.49, -.52, left*.27, -.53, left*.11, -.52)
    ctx.line_to(notch, -.39)
    ctx.line_to(right*.29, -.48)
    ctx.curve_to(right*.79, -.45, right*1.12+bend, -.19, right*.91+bend, -.02)
    ctx.curve_to(right*.82+bend, .17, right*.42+bend*.67, .32, 0, .49)
    ctx.close_path()
    # Sample pigment from the original print, at a different flower per flight.
    x, y = WASHES[index % len(WASHES)]
    pigment = cairo.SurfacePattern(painting)
    pigment.set_matrix(cairo.Matrix(xx=24, yy=31, x0=x, y0=y))
    ctx.set_source(pigment)
    ctx.fill_preserve()
    ctx.clip()
    tint = cairo.LinearGradient(-.13*turn, -.52, .12*turn, .48)
    tint.add_color_stop_rgba(0, 1, .97, .86, .55+.20*curl)
    tint.add_color_stop_rgba(.48, 1, .73, .63, .08)
    tint.add_color_stop_rgba(1, .64, .08, .08, .71)
    ctx.set_source(tint)
    ctx.paint()
    # A wash on the curled edge and pigment lines converging on the base.
    ctx.move_to(notch, -.39)
    ctx.curve_to(bend*.6, -.13, bend*.83, .19, 0, .49)
    ctx.line_to(.6, .5)
    ctx.line_to(.6, -.5)
    ctx.set_source_rgba(1., .96, .87, .16+.13*curl)
    ctx.fill()
    for vein in (-.21, .08, .17):
        ctx.move_to(.01, .49)
        ctx.curve_to(.5*bend+vein*turn, .31, .61*bend+1.3*vein*turn, .05,
                     .7*bend+vein*turn, -.17)
        ctx.line_to(0, .47)
        ctx.set_source_rgba(.64, .10, .06, .16)
        ctx.fill()
    ctx.restore()


def blossom(ctx, painting, t):
    for i, (x, y, dx, dy, lift, size, flight, interval, offset) in enumerate(FLIGHTS):
        u = ((t+offset) % interval) / flight
        if u >= 1:
            continue
        # A common breeze carries small groups away from the branch. Flutter
        # depends on size, and the downward motion eases as each petal lifts.
        breeze = math.sin(1.03*t - .004*(x+dx*u))
        phase = math.tau*u
        flutter = t*(2.65 - size*.023) + i*2.4 + .42*breeze
        drift = math.sin(phase*.5)
        px = x + dx*(u-.058*math.sin(phase)) + drift*(24*breeze+9*math.sin(flutter))
        py = y + dy*u - lift*drift + drift*(15*math.cos(flutter)+11*breeze)
        alpha = smooth(u/.085)*smooth((1-u)/.12)*min(.98, .50+size*.014)
        ctx.save()
        ctx.translate(px, py)
        # Keep opacity local to the whole petal, including its translucent folds.
        ctx.rectangle(-size, -size, 2*size, 2*size)
        ctx.clip()
        ctx.push_group()
        petal(ctx, painting, i, .65*i+.37*t+.72*math.sin(flutter),
              .83*flutter+.52*math.sin(.65*t+i), size)
        ctx.pop_group_to_source()
        ctx.paint_with_alpha(alpha)
        ctx.restore()


def mist(ctx, t):
    # Feather broken banks of paper-colored mist across the two lower ridges.
    for x, y, radius, depth, phase in ((485, 403, 176, 34, 0),
                                        (605, 482, 148, 38, 2.4),
                                        (663, 531, 126, 24, 4.3)):
        wave = .34*t+phase
        ctx.save()
        ctx.translate(x+41*math.sin(wave), y+5*math.cos(wave))
        ctx.rotate(-.12+phase*.05)
        ctx.scale(radius, depth)
        fog = cairo.RadialGradient(0, 0, 0, 0, 0, 1)
        fog.add_color_stop_rgba(0, 1, .958, .87, .16+.065*math.sin(wave+1.2))
        fog.add_color_stop_rgba(1, 1, .958, .87, 0)
        ctx.set_source(fog)
        ctx.rectangle(-1, -1, 2, 2)
        ctx.fill()
        ctx.restore()


def swallows(ctx, t):
    # A short flight across the red sun, with long quiet stretches between passes.
    for lag, level, size in ((0, 0, 1), (.81, 23, .72), (1.22, -5, .55)):
        age = (t+1.55-lag) % 25
        if age >= 9:
            continue
        x = 490 + 59*age
        y = 162 + level - 31*math.sin(.52*age) + 6*math.sin(age*1.7+lag)
        # The birds appear just beyond the summit and alternate flaps and glides.
        beat = math.sin(17*age+level) * max(0, math.cos(2.65*age+lag))**2
        ctx.save()
        ctx.translate(x, y)
        ctx.scale(size, size)
        ctx.rotate(.14*math.sin(1.7*age+lag))
        ctx.set_source_rgba(.106, .082, .075, .87*smooth(age/.95)*smooth((9-age)/.9))
        tip = -5+beat*9
        ctx.move_to(-13, tip)
        ctx.curve_to(-8, -5+beat*5, -4, -5, 0, -.5)
        ctx.curve_to(4, -6, 7, -4+beat*4, 11, tip-1)
        ctx.curve_to(7, tip+4, 4, -2, 1, 2)
        ctx.line_to(-1, 2)
        ctx.curve_to(-6, -2, -9, tip+3, -13, tip)
        ctx.fill()
        ctx.restore()


class Scene:
    text = "#241F1D"
    tag = "#B03924"
    subtitle = "S T R E A M I N G   H O S T"
    positions = (.74,) * 3
    duration = 1

    def __init__(self, data):
        if isinstance(data, GdkPixbuf.Pixbuf):
            self.image = data
        else:
            loader = GdkPixbuf.PixbufLoader.new_with_type("jpeg")
            loader.write(data)
            loader.close()
            self.image = loader.get_pixbuf()
        self.painting = None
        self.backdrop = None
        self.layout = None

    @staticmethod
    def ease(t):
        return t

    def prepare(self, w, h, position, resolution):
        # Filter the JPEG and blend it into the paper only on resize or a
        # monitor scale change. Leave the moving layers at native resolution.
        self.backdrop = cairo.ImageSurface(cairo.FORMAT_RGB24, w*resolution, h*resolution)
        self.backdrop.set_device_scale(resolution, resolution)
        ctx = cairo.Context(self.backdrop)
        ctx.set_source_rgb(244/255, 234/255, 217/255)
        ctx.paint()
        height = min(.65*h, w*1.06)
        width = max(w, 4*height/3)
        scale = max(width/self.image.get_width(), height/self.image.get_height())
        x, y = (w-width)*position, h-height
        ctx.translate(x, y)
        mask = cairo.LinearGradient(0, 0, 0, .15*height)
        mask.add_color_stop_rgba(0, 1, 1, 1, 0)
        mask.add_color_stop_rgba(1, 1, 1, 1, 1)
        if self.painting is None:
            Gdk.cairo_set_source_pixbuf(ctx, self.image, 0, 0)
            self.painting = ctx.get_source().get_surface()
        ox = (self.image.get_width()-width/scale)/2
        oy = (self.image.get_height()-height/scale)/2
        pattern = cairo.SurfacePattern(self.painting)
        pattern.set_matrix(cairo.Matrix(xx=1/scale, yy=1/scale, x0=ox, y0=oy))
        pattern.set_filter(cairo.FILTER_GOOD)
        ctx.set_source(pattern)
        ctx.mask(mask)
        self.transform = cairo.Matrix(xx=scale, yy=scale, x0=x-ox*scale, y0=y-oy*scale)

    def draw(self, ctx, w, h, elapsed, position):
        dx, dy = ctx.get_target().get_device_scale()
        resolution = min(3, max(1, round(max(dx, dy)*abs(ctx.get_matrix().xx))))
        layout = (w, h, position, resolution)
        if layout != self.layout:
            self.prepare(*layout)
            self.layout = layout
        ctx.save()
        ctx.set_source_surface(self.backdrop)
        ctx.paint()
        if elapsed is not None:
            ctx.transform(self.transform)
            mist(ctx, elapsed)
            swallows(ctx, elapsed)
            blossom(ctx, self.painting, elapsed)
        ctx.restore()
