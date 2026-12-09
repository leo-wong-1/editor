use etagere::euclid::Point2D;
use exception::Exception;
use lyon::algorithms::measure::PathMeasurements;
use lyon::algorithms::measure::SampleType;
use lyon::geom::Angle;
use lyon::math;
pub use lyon::math::Transform;
use lyon::math::Vector;
use lyon::math::vector;
use lyon::path;
use lyon::path::ArcFlags;
use lyon::path::Builder;
use lyon::path::BuilderImpl;
use lyon::path::Polygon;
use lyon::path::builder::WithSvg;
use lyon::path::traits::SvgPathBuilder as _;
use lyon::tessellation::BuffersBuilder;
pub(crate) use lyon::tessellation::FillOptions;
use lyon::tessellation::FillTessellator;
use lyon::tessellation::FillVertex;
pub(crate) use lyon::tessellation::StrokeOptions;
use lyon::tessellation::StrokeTessellator;
use lyon::tessellation::StrokeVertex;
use lyon::tessellation::VertexBuffers;

use crate::Path;
use crate::Pixels;
use crate::Point;
use crate::point;
use crate::px;

/// Style of the PathBuilder.
enum PathStyle {
    /// Stroke style.
    Stroke(StrokeOptions),
    /// Fill style.
    Fill(FillOptions),
}

/// A [`Path`] builder.
pub struct PathBuilder {
    raw: WithSvg<BuilderImpl>,
    transform: Option<Transform>,
    /// PathStyle of the PathBuilder.
    style: PathStyle,
    dash_array: Option<Vec<Pixels>>,
}

impl From<Builder> for PathBuilder {
    fn from(builder: Builder) -> Self {
        Self { raw: builder.with_svg(), ..Default::default() }
    }
}

impl From<WithSvg<BuilderImpl>> for PathBuilder {
    fn from(raw: WithSvg<BuilderImpl>) -> Self {
        Self { raw, ..Default::default() }
    }
}

impl From<math::Point> for Point<Pixels> {
    fn from(p: math::Point) -> Self {
        point(px(p.x), px(p.y))
    }
}

impl From<Point<Pixels>> for math::Point {
    fn from(p: Point<Pixels>) -> Self {
        math::point(p.x.0, p.y.0)
    }
}

impl From<Point<Pixels>> for Vector {
    fn from(p: Point<Pixels>) -> Self {
        vector(p.x.0, p.y.0)
    }
}

impl From<Point<Pixels>> for Point2D<f32, Pixels> {
    fn from(p: Point<Pixels>) -> Self {
        Point2D::new(p.x.0, p.y.0)
    }
}

impl Default for PathBuilder {
    fn default() -> Self {
        Self {
            raw: path::Path::builder().with_svg(),
            style: PathStyle::Fill(FillOptions::default()),
            transform: None,
            dash_array: None,
        }
    }
}

impl PathBuilder {
    /// Creates a new [`PathBuilder`] to build a Stroke path.
    pub fn stroke(width: Pixels) -> Self {
        Self { style: PathStyle::Stroke(StrokeOptions::default().with_line_width(width.0)), ..Self::default() }
    }

    /// Creates a new [`PathBuilder`] to build a Fill path.
    pub fn fill() -> Self {
        Self::default()
    }

    /// Move the current point to the given point.
    #[inline]
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.raw.move_to(to.into());
    }

    /// Draw a straight line from the current point to the given point.
    #[inline]
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.raw.line_to(to.into());
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    #[inline]
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.raw.quadratic_bezier_to(ctrl.into(), to.into());
    }

    /// Adds an elliptical arc.
    pub fn arc_to(
        &mut self,
        radii: Point<Pixels>,
        x_rotation: Pixels,
        large_arc: bool,
        sweep: bool,
        to: Point<Pixels>,
    ) {
        self.raw.arc_to(radii.into(), Angle::degrees(x_rotation.into()), ArcFlags { large_arc, sweep }, to.into());
    }

    /// Adds a polygon.
    pub fn add_polygon(&mut self, points: &[Point<Pixels>], closed: bool) {
        let points = points.iter().copied().map(Into::into).collect::<Vec<_>>();
        self.raw.add_polygon(Polygon { points: points.as_ref(), closed });
    }

    /// Close the current sub-path.
    #[inline]
    pub fn close(&mut self) {
        self.raw.close();
    }

    /// Builds into a [`Path`].
    #[inline]
    pub fn build(self) -> Result<Path<Pixels>, Exception> {
        let path = if let Some(transform) = self.transform {
            self.raw.build().transformed(&transform)
        } else {
            self.raw.build()
        };

        match self.style {
            PathStyle::Stroke(options) => Self::tessellate_stroke(self.dash_array, &path, &options),
            PathStyle::Fill(options) => Self::tessellate_fill(&path, options),
        }
    }

    fn tessellate_fill(path: &path::Path, options: FillOptions) -> Result<Path<Pixels>, Exception> {
        // Will contain the result of the tessellation.
        let mut buf: VertexBuffers<math::Point, u16> = VertexBuffers::new();
        let mut tessellator = FillTessellator::new();

        // Compute the tessellation.
        tessellator.tessellate_path(
            path,
            &options,
            &mut BuffersBuilder::new(&mut buf, |vertex: FillVertex| vertex.position()),
        )?;

        Ok(Self::build_path(&buf))
    }

    fn tessellate_stroke(
        dash_array: Option<Vec<Pixels>>,
        path: &path::Path,
        options: &StrokeOptions,
    ) -> Result<Path<Pixels>, Exception> {
        let path = if let Some(dash_array) = dash_array {
            let measurements = PathMeasurements::from_path(path, 0.01);
            let mut sampler = measurements.create_sampler(path, SampleType::Normalized);
            let mut builder = path::Path::builder();

            let total_length = sampler.length();
            let dash_array_len = dash_array.len();
            let mut pos = 0.;
            let mut dash_index = 0;
            while pos < total_length {
                let dash_length = dash_array[dash_index % dash_array_len].0;
                let next_pos = (pos + dash_length).min(total_length);
                if dash_index % 2 == 0 {
                    let start = pos / total_length;
                    let end = next_pos / total_length;
                    sampler.split_range(start..end, &mut builder);
                }
                pos = next_pos;
                dash_index += 1;
            }

            &builder.build()
        } else {
            path
        };

        // Will contain the result of the tessellation.
        let mut buf: VertexBuffers<math::Point, u16> = VertexBuffers::new();
        let mut tessellator = StrokeTessellator::new();

        // Compute the tessellation.
        tessellator.tessellate_path(
            path,
            options,
            &mut BuffersBuilder::new(&mut buf, |vertex: StrokeVertex| vertex.position()),
        )?;

        Ok(Self::build_path(&buf))
    }

    /// Builds a [`Path`] from a [`lyon::tessellation::VertexBuffers`].
    fn build_path(buf: &VertexBuffers<math::Point, u16>) -> Path<Pixels> {
        if buf.vertices.is_empty() {
            return Path::new(Point::default());
        }

        let first_point = buf.vertices[0];

        let mut path = Path::new(first_point.into());
        for i in 0..buf.indices.len() / 3 {
            let i0 = buf.indices[i * 3] as usize;
            let i1 = buf.indices[i * 3 + 1] as usize;
            let i2 = buf.indices[i * 3 + 2] as usize;

            let v0 = buf.vertices[i0];
            let v1 = buf.vertices[i1];
            let v2 = buf.vertices[i2];

            path.push_triangle((v0.into(), v1.into(), v2.into()), (point(0., 1.), point(0., 1.), point(0., 1.)));
        }

        path
    }
}
