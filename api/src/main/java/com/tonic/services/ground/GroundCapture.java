package com.tonic.services.ground;

import com.tonic.services.streamer.DelegatingGraphics;
import com.tonic.services.streamer.MirrorOverlays;
import com.tonic.services.streamer.Streamer;

import java.awt.AlphaComposite;
import java.awt.BasicStroke;
import java.awt.Color;
import java.awt.Composite;
import java.awt.FontMetrics;
import java.awt.Graphics2D;
import java.awt.Rectangle;
import java.awt.Shape;
import java.awt.geom.AffineTransform;
import java.awt.geom.PathIterator;
import java.util.Arrays;

/**
 * Graphics an overlay layer draws through: lines and polygons whose every corner is a ground point go to the ground pass, everything else is drawn as usual. While streamer mode is on, what goes to the ground pass is also drawn flat for the mirror, where stock RuneLite would draw it.
 */
final class GroundCapture extends DelegatingGraphics
{
    private static final double EPSILON = 1e-3;
    private static final int MAX_VERTICES = 4096;

    private final double canvasM00;
    private final double canvasM01;
    private final double canvasM02;
    private final double canvasM10;
    private final double canvasM11;
    private final double canvasM12;
    private final boolean canvasValid;

    GroundCapture(Graphics2D graphics)
    {
        super(graphics, false);
        AffineTransform transform = graphics.getTransform();
        double det = transform.getScaleX() * transform.getScaleY() - transform.getShearX() * transform.getShearY();
        if (det == 0 || !Double.isFinite(det))
        {
            canvasValid = false;
            canvasM00 = canvasM01 = canvasM02 = canvasM10 = canvasM11 = canvasM12 = 0;
        }
        else
        {
            canvasValid = true;
            canvasM00 = transform.getScaleY() / det;
            canvasM01 = -transform.getShearX() / det;
            canvasM02 = (transform.getShearX() * transform.getTranslateY() - transform.getScaleY() * transform.getTranslateX()) / det;
            canvasM10 = -transform.getShearY() / det;
            canvasM11 = transform.getScaleX() / det;
            canvasM12 = (transform.getShearY() * transform.getTranslateX() - transform.getScaleX() * transform.getTranslateY()) / det;
        }
    }

    private GroundCapture(Graphics2D graphics, boolean owned, boolean canvasValid,
                          double canvasM00, double canvasM01, double canvasM02,
                          double canvasM10, double canvasM11, double canvasM12)
    {
        super(graphics, owned);
        this.canvasValid = canvasValid;
        this.canvasM00 = canvasM00;
        this.canvasM01 = canvasM01;
        this.canvasM02 = canvasM02;
        this.canvasM10 = canvasM10;
        this.canvasM11 = canvasM11;
        this.canvasM12 = canvasM12;
    }

    @Override
    protected Graphics2D wrap(Graphics2D child)
    {
        return new GroundCapture(child, true, canvasValid, canvasM00, canvasM01, canvasM02, canvasM10, canvasM11, canvasM12);
    }

    /**
     * Does nothing: java.awt.Graphics finalizes by calling dispose(), which would run the owned-child disposal on the single finalizer thread for every wrapper its caller did not dispose. Disposal is explicit instead, by GroundHooks when the frame ends and by whoever called create(); an undisposed wrapper's child is a create() copy holding no resource of its own, so reclaiming the wrapper is enough.
     */
    @Override
    public void finalize()
    {
    }

    @Override
    public void draw(Shape shape)
    {
        if (!capture(shape, false))
        {
            graphics.draw(shape);
        }
        else if (Streamer.mirroring)
        {
            MirrorOverlays.captured(graphics, mirror -> mirror.draw(shape));
        }
    }

    @Override
    public void fill(Shape shape)
    {
        if (!capture(shape, true))
        {
            graphics.fill(shape);
        }
        else if (Streamer.mirroring)
        {
            MirrorOverlays.captured(graphics, mirror -> mirror.fill(shape));
        }
    }

    @Override
    public void drawPolygon(int[] xPoints, int[] yPoints, int count)
    {
        if (!capture(xPoints, yPoints, count, true, false))
        {
            graphics.drawPolygon(xPoints, yPoints, count);
        }
        else if (Streamer.mirroring)
        {
            MirrorOverlays.captured(graphics, mirror -> mirror.drawPolygon(xPoints, yPoints, count));
        }
    }

    @Override
    public void fillPolygon(int[] xPoints, int[] yPoints, int count)
    {
        if (!capture(xPoints, yPoints, count, true, true))
        {
            graphics.fillPolygon(xPoints, yPoints, count);
        }
        else if (Streamer.mirroring)
        {
            MirrorOverlays.captured(graphics, mirror -> mirror.fillPolygon(xPoints, yPoints, count));
        }
    }

    @Override
    public void drawPolyline(int[] xPoints, int[] yPoints, int count)
    {
        if (!capture(xPoints, yPoints, count, false, false))
        {
            graphics.drawPolyline(xPoints, yPoints, count);
        }
        else if (Streamer.mirroring)
        {
            MirrorOverlays.captured(graphics, mirror -> mirror.drawPolyline(xPoints, yPoints, count));
        }
    }

    @Override
    public void drawLine(int x1, int y1, int x2, int y2)
    {
        if (!capture(new int[]{x1, x2}, new int[]{y1, y2}, 2, false, false))
        {
            graphics.drawLine(x1, y1, x2, y2);
        }
        else if (Streamer.mirroring)
        {
            MirrorOverlays.captured(graphics, mirror -> mirror.drawLine(x1, y1, x2, y2));
        }
    }

    private boolean capture(Shape shape, boolean fill)
    {
        if (!paintable(fill))
        {
            return false;
        }

        PathIterator path = shape.getPathIterator(null);
        int[] xs = new int[8];
        int[] ys = new int[8];
        int count = 0;
        boolean closed = false;
        boolean moved = false;
        double[] coords = new double[6];
        while (!path.isDone())
        {
            int segment = path.currentSegment(coords);
            if (segment == PathIterator.SEG_CLOSE)
            {
                closed = true;
            }
            else if (closed || (segment != PathIterator.SEG_LINETO && segment != PathIterator.SEG_MOVETO) || (segment == PathIterator.SEG_MOVETO && moved))
            {
                return false;
            }
            else
            {
                moved = true;
                long x = Math.round(coords[0]);
                long y = Math.round(coords[1]);
                if (Math.abs(coords[0] - x) > EPSILON || Math.abs(coords[1] - y) > EPSILON || count == MAX_VERTICES)
                {
                    return false;
                }
                if (count == xs.length)
                {
                    xs = Arrays.copyOf(xs, count * 2);
                    ys = Arrays.copyOf(ys, count * 2);
                }
                xs[count] = (int) x;
                ys[count] = (int) y;
                count++;
            }
            path.next();
        }

        if (count > 1 && xs[0] == xs[count - 1] && ys[0] == ys[count - 1])
        {
            count--;
            closed = true;
        }
        return record(xs, ys, count, closed || fill, fill);
    }

    private boolean capture(int[] xPoints, int[] yPoints, int count, boolean closed, boolean fill)
    {
        if (count < 2 || count > MAX_VERTICES || xPoints.length < count || yPoints.length < count || !paintable(fill))
        {
            return false;
        }
        return record(xPoints.clone(), yPoints.clone(), count, closed, fill);
    }

    private boolean record(int[] xs, int[] ys, int count, boolean closed, boolean fill)
    {
        if (count < 2 || (fill && count < 3))
        {
            return false;
        }

        if (!canvasValid)
        {
            return false;
        }
        AffineTransform transform = graphics.getTransform();
        double p00 = canvasM00 * transform.getScaleX() + canvasM01 * transform.getShearY();
        double p01 = canvasM00 * transform.getShearX() + canvasM01 * transform.getScaleY();
        double p10 = canvasM10 * transform.getScaleX() + canvasM11 * transform.getShearY();
        double p11 = canvasM10 * transform.getShearX() + canvasM11 * transform.getScaleY();
        if (Math.abs(p00 - 1) > EPSILON || Math.abs(p11 - 1) > EPSILON || Math.abs(p01) > EPSILON || Math.abs(p10) > EPSILON)
        {
            return false;
        }
        double offsetX = canvasM00 * transform.getTranslateX() + canvasM01 * transform.getTranslateY() + canvasM02;
        double offsetY = canvasM10 * transform.getTranslateX() + canvasM11 * transform.getTranslateY() + canvasM12;
        for (int i = 0; i < count; i++)
        {
            double x = xs[i] + offsetX;
            double y = ys[i] + offsetY;
            long rx = Math.round(x);
            long ry = Math.round(y);
            if (Math.abs(x - rx) > EPSILON || Math.abs(y - ry) > EPSILON)
            {
                return false;
            }
            xs[i] = (int) rx;
            ys[i] = (int) ry;
        }

        GroundPoint[] points = GroundShape.match(xs, ys, count);
        if (points == null)
        {
            return false;
        }

        float width = 0;
        float[] dash = null;
        float dashPhase = 0;
        if (!fill)
        {
            BasicStroke stroke = (BasicStroke) graphics.getStroke();
            width = stroke.getLineWidth();
            dash = stroke.getDashArray();
            dashPhase = stroke.getDashPhase();
        }

        GroundShape shape = new GroundShape(points, closed, fill, argb(), width, dash, dashPhase);
        return CapturedShapes.record(shape);
    }

    private boolean paintable(boolean fill)
    {
        if (!(graphics.getPaint() instanceof Color))
        {
            return false;
        }
        Composite composite = graphics.getComposite();
        if (!(composite instanceof AlphaComposite) || ((AlphaComposite) composite).getRule() != AlphaComposite.SRC_OVER)
        {
            return false;
        }
        return fill || graphics.getStroke() instanceof BasicStroke;
    }

    private int argb()
    {
        Color color = (Color) graphics.getPaint();
        float extra = ((AlphaComposite) graphics.getComposite()).getAlpha();
        int alpha = Math.round(color.getAlpha() * extra);
        return (alpha << 24) | (color.getRGB() & 0xFFFFFF);
    }

    /**
     * @return the graphics this draws through
     */
    Graphics2D target()
    {
        return graphics;
    }

    @Override
    public void draw3DRect(int x, int y, int width, int height, boolean raised)
    {
        graphics.draw3DRect(x, y, width, height, raised);
    }

    @Override
    public void fill3DRect(int x, int y, int width, int height, boolean raised)
    {
        graphics.fill3DRect(x, y, width, height, raised);
    }

    @Override
    public FontMetrics getFontMetrics()
    {
        return graphics.getFontMetrics();
    }

    @Override
    public Rectangle getClipBounds(Rectangle rectangle)
    {
        return graphics.getClipBounds(rectangle);
    }

    @Override
    public boolean hitClip(int x, int y, int width, int height)
    {
        return graphics.hitClip(x, y, width, height);
    }
}
