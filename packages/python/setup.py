"""Puts the library into the package. SANDPIPERDB_LIBRARY names one that is built already; otherwise cargo builds it."""
import os, pathlib, shutil, subprocess
from setuptools import Distribution, setup
from setuptools.command.bdist_wheel import bdist_wheel
from setuptools.command.build_py import build_py

here = pathlib.Path(__file__).resolve().parent


class Build(build_py):
    def run(self):
        super().run()
        given = os.environ.get("SANDPIPERDB_LIBRARY")
        root = here.parent.parent
        if not given:
            subprocess.run(["cargo", "build", "--release", "-p", "sandpiperdb-library"], cwd=root, check=True)
            given = root / "target/release/libsandpiperdb.so"
        to = pathlib.Path(self.build_lib) / "sandpiperdb/libsandpiperdb.so"
        shutil.copyfile(given, to)
        if shutil.which("strip"):
            subprocess.run(["strip", "--strip-unneeded", to], check=True)


class Wheel(bdist_wheel):
    """It holds a program for this kind of machine, but nothing that depends on the version of Python."""

    def finalize_options(self):
        super().finalize_options()
        self.root_is_pure = False

    def get_tag(self):
        return "py3", "none", super().get_tag()[2]


class Native(Distribution):
    def has_ext_modules(self):
        return True


setup(cmdclass={"build_py": Build, "bdist_wheel": Wheel}, distclass=Native)
