// three.js test: load the library from a CDN, render an animated scene and
// report what the browser did (WebGL version, frame rate, GL errors).
(function () {
  'use strict';
  var $ = function (s) { return document.querySelector(s); };
  var run = $('#three-run'), stop = $('#three-stop'), status = $('#three-status'), stage = $('#three-stage');
  var current = null;

  function say(text, cls) {
    status.textContent = text;
    status.className = cls || 'muted';
  }

  function halt() {
    if (!current) return;
    current.stopped = true;
    cancelAnimationFrame(current.raf);
    try { current.renderer.dispose(); } catch (e) {}
    current = null;
    stop.disabled = true;
    run.disabled = false;
  }

  function buildScene(THREE, renderer, w, h) {
    renderer.shadowMap.enabled = true;
    var scene = new THREE.Scene();
    scene.background = new THREE.Color(0x203040);
    scene.fog = new THREE.Fog(0x203040, 6, 20);
    var camera = new THREE.PerspectiveCamera(55, w / h, 0.1, 100);
    camera.position.set(2.6, 2.1, 3.6);
    camera.lookAt(0, 0, 0);
    var cube = new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1),
      new THREE.MeshStandardMaterial({ color: 0xff8040, roughness: 0.4, metalness: 0.2 }));
    cube.castShadow = true;
    scene.add(cube);
    var ball = new THREE.Mesh(new THREE.SphereGeometry(0.4, 32, 16),
      new THREE.MeshPhongMaterial({ color: 0x4080ff, shininess: 60 }));
    ball.position.set(-1.3, 0, 0.6);
    ball.castShadow = true;
    scene.add(ball);
    var data = new Uint8Array(8 * 8 * 4);
    for (var i = 0; i < 64; i++) {
      var on = ((i % 8) + Math.floor(i / 8)) % 2;
      data.set(on ? [235, 235, 245, 255] : [91, 77, 255, 255], i * 4);
    }
    var tex = new THREE.DataTexture(data, 8, 8);
    tex.magFilter = THREE.NearestFilter;
    tex.needsUpdate = true;
    var floor = new THREE.Mesh(new THREE.PlaneGeometry(6, 6), new THREE.MeshLambertMaterial({ map: tex }));
    floor.rotation.x = -Math.PI / 2;
    floor.position.y = -0.5;
    floor.receiveShadow = true;
    scene.add(floor);
    scene.add(new THREE.AmbientLight(0xffffff, 0.35));
    var sun = new THREE.DirectionalLight(0xffffff, 2);
    sun.position.set(3, 5, 2);
    sun.castShadow = true;
    scene.add(sun);
    var glow = new THREE.PointLight(0xff60a0, 4, 10);
    glow.position.set(-1.5, 1.5, 1.5);
    scene.add(glow);
    return { scene: scene, camera: camera, cube: cube, ball: ball };
  }

  run.addEventListener('click', function () {
    halt();
    var version = $('#three-version').value;
    var webgl1 = version === '0.162.0';
    run.disabled = true;
    say('Loading three.js ' + version + ' from cdn.jsdelivr.net…');
    import('https://cdn.jsdelivr.net/npm/three@' + version + '/build/three.module.js').then(function (THREE) {
      stage.textContent = '';
      var w = Math.min(640, stage.clientWidth || 640), h = Math.round(w * 9 / 16);
      var canvas = document.createElement('canvas');
      var ctx = canvas.getContext(webgl1 ? 'webgl' : 'webgl2', { antialias: false });
      if (!ctx) throw new Error('this browser has no ' + (webgl1 ? 'WebGL 1' : 'WebGL 2') + ' context');
      var renderer = new THREE.WebGLRenderer({ canvas: canvas, context: ctx, antialias: false });
      renderer.setPixelRatio(1);
      renderer.setSize(w, h);
      stage.appendChild(canvas);
      var s = buildScene(THREE, renderer, w, h);
      var job = { renderer: renderer, stopped: false, raf: 0 };
      current = job;
      stop.disabled = false;
      var frames = 0, start = performance.now(), last = start;
      function tick(now) {
        if (job.stopped) return;
        var t = (now - start) / 1000;
        s.cube.rotation.set(t * 0.6, t * 0.9, 0);
        s.ball.position.y = Math.abs(Math.sin(t * 2)) * 0.8;
        renderer.render(s.scene, s.camera);
        frames++;
        if (now - last > 500 || frames === 1) {
          var fps = frames > 1 ? (frames * 1000 / (now - start)).toFixed(1) : '…';
          var err = ctx.getError();
          say('three.js r' + THREE.REVISION + ' · WebGL ' + (renderer.capabilities.isWebGL2 ? 2 : 1) +
            ' · ' + renderer.info.render.calls + ' draw calls · ' + fps + ' fps · GL errors: ' +
            (err ? '0x' + err.toString(16) : 'none'), err ? 'fail' : 'pass');
          last = now;
        }
        job.raf = requestAnimationFrame(tick);
      }
      job.raf = requestAnimationFrame(tick);
    }).catch(function (e) {
      say('three.js failed: ' + (e && e.message ? e.message : e), 'fail');
      run.disabled = false;
    });
  });

  stop.addEventListener('click', function () {
    halt();
    say('Stopped.');
  });

  // `/#three-run` (or `/#three-run-162`) starts the test on load, so a link
  // can open the page straight into the demo.
  if (location.hash.indexOf('#three-run') === 0) {
    if (location.hash === '#three-run-162') $('#three-version').value = '0.162.0';
    $('#three').scrollIntoView();
    run.click();
  }
})();
