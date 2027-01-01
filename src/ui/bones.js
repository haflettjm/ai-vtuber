// Read-only view of outbound AvatarCmd events. The rig is illustrative:
// numbered OSC trackers have no anatomical mapping in AvatarConfig.
class MotionPreview extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({mode: 'open'});
    const node = (tag, text = '', parent = root) => {
      const n = document.createElement(tag);
      n.textContent = text;
      parent.append(n);
      return n;
    };
    node('style', `
      :host { container-type:inline-size; display:flex; flex-direction:column; height:100%; min-height:0;
        color:#eff3fc; background:#11151c; font:13px/1.4 system-ui,sans-serif }
      :host([hidden]) { display:none }
      div { position:relative; flex:1; min-height:0; overflow:hidden }
      canvas { position:absolute; width:100%; height:100%; inset:0 }
      nav { display:flex; align-items:center; gap:5px; padding:6px 9px; background:#1b1f27 }
      button,select { color:inherit; font:inherit; border:1px solid #404954;
        padding:4px 7px; background:#202630; border-radius:5px; cursor:pointer; min-width:0 }
      select { flex:1 }
      @container (max-width:245px) { nav { flex-wrap:wrap } select { flex-basis:100% } button { flex:1 } }
      button:hover { background:#384353 }
      :focus-visible { outline:2px solid #ffa570 }
      output { position:absolute; top:7px; left:9px; color:#ffb384; font-size:12px;
        max-width:55%; overflow-wrap:anywhere; background:#11151cce; border-radius:4px; padding:2px 4px }
      small { padding:5px 10px; font-size:12px; color:#c1cfe0; overflow-wrap:anywhere;
        max-height:4.2em; overflow:auto; white-space:pre-wrap }
      [hidden] { display:none }
    `);
    const stage = node('div');
    this.canvas = node('canvas','',stage);
    this.canvas.setAttribute('role','img');
    this.canvas.setAttribute('aria-label','Approximate joint motion from avatar commands');
    this.caption = node('output','',stage);
    this.detail = node('small');
    this.detail.tabIndex = 0;
    const nav = node('nav');
    this.demo = this.hasAttribute('demo');
    this.selector = node('select','',nav);
    this.selector.setAttribute('aria-label','Preview movement');
    const options = this.demo ? ['Auto','Wave','Nod','Bow','Point','Walk','Idle'] :
      ['Commands','Sample wave','Sample nod','Sample bow','Sample point','Sample walk'];
    for (const label of options) node('option',label,this.selector);
    this.selector.onchange = () => {
      this.sample = this.selector.selectedIndex ? options[this.selector.selectedIndex].replace('Sample ','').toLowerCase() : '';
      this.update();
    };
    this.side = false;
    const angle = node('button','Front',nav);
    angle.title = 'Switch between front and side views';
    angle.onclick = () => {
      this.side = !this.side;
      angle.textContent = this.side ? 'Side' : 'Front';
      this.draw();
    };
    const motion = matchMedia('(prefers-reduced-motion: reduce)');
    this.paused = motion.matches;
    const pause = node('button',this.paused ? 'Play' : 'Pause',nav);
    pause.title = 'Pause or play preview animation only';
    pause.onclick = () => {
      this.paused = !this.paused;
      pause.textContent = this.paused ? 'Play' : 'Pause';
      this.update();
    };
    this.time = 0;
    this.observer = new ResizeObserver(() => this.update());
    this.reset();
  }

  connectedCallback() { this.observer.observe(this.canvas); }
  disconnectedCallback() { this.observer.disconnect(); cancelAnimationFrame(this.frame); }

  reset(message = 'Waiting for avatar commands') {
    this.gesture = '';
    this.move = [0,0,0];
    this.gaze = [0,0];
    this.trackers = new Map();
    this.speaking = false;
    this.listening = false;
    this.thinking = false;
    this.weight = 0;
    this.rms = 0;
    this.headRpy = [0,0,0];
    this.label = this.demo ? 'Demo' : message;
    this.update();
  }

  onBusEvent(type, data = {}) {
    switch (type) {
      case 'voice_start':
        this.listening = true; this.thinking = false;
        if (!this.speaking) this.label = 'Listening';
        this.update();
        break;
      case 'voice_end': case 'voice_discard':
        this.listening = false;
        if (!this.speaking && !this.thinking) this.label = 'Idle';
        this.update();
        break;
      case 'user_turn':
        this.thinking = true; this.listening = false;
        this.label = 'Thinking';
        this.update();
        break;
      case 'reply':
        this.thinking = false;
        this.update();
        break;
      case 'speech_start':
        this.speaking = true; this.listening = false; this.thinking = false;
        this.time = 0; this.label = 'Speaking';
        this.update();
        break;
      case 'speech_viseme':
        this.speaking = true;
        this.weight = data.weight || 0;
        this.rms = data.rms || 0;
        if (Array.isArray(data.head) && data.head.length === 3) this.headRpy = data.head;
        this.label = 'Speaking · ' + (data.viseme || 'neutral');
        break;
      case 'speech_end':
        this.speaking = false; this.weight = 0; this.rms = 0; this.headRpy = [0,0,0];
        this.label = 'Idle';
        this.update();
        break;
      case 'turn_cancel':
        this.speaking = false; this.thinking = false; this.weight = 0; this.rms = 0; this.headRpy = [0,0,0];
        this.label = 'Interrupted';
        this.update();
        break;
    }
  }

  accept({cmd, allowed, reason, result}) {
    if (!cmd) return;
    if (!allowed) {
      this.label = 'Blocked · ' + cmd.op + ' · ' + reason;
      this.update();
      return;
    }
    if (reason === 'emergency_stop') {
      this.selector.selectedIndex = 0;
      this.sample = '';
      this.reset('Emergency stop');
      return;
    }
    const delivery = result?.startsWith('osc:') ? 'OSC sent' : 'Dry run';
    this.label = this.demo ? 'Demo' : delivery + ' · ' + cmd.op;
    const vector = v => v.map(n=>n.toFixed(2)).join(' ');
    switch (cmd.op) {
      case 'gesture': this.gesture = cmd.name.toLowerCase(); this.label += ' · ' + cmd.name; this.time = 0; break;
      case 'gaze': this.gaze = [cmd.x,cmd.y]; this.label += ' ' + vector(this.gaze); break;
      case 'speaking': this.speaking = cmd.on; break;
      case 'expression': this.label += ' · ' + cmd.emotion; break;
      case 'move':
        this.move = [cmd.forward,cmd.strafe,cmd.turn].map(n=>Math.max(-1,Math.min(1,n)));
        this.label += ' ' + vector(this.move);
        break;
      case 'stop_move': this.move = [0,0,0]; break;
      case 'tracker_pose':
        this.trackers.set(cmd.slot,cmd);
        this.label += ' · ' + cmd.slot + '\npos ' + vector(cmd.pos) + '   rot ' + vector(cmd.rot);
        break;
    }
    this.update();
  }

  update() {
    cancelAnimationFrame(this.frame);
    const moving = this.move.some(Boolean);
    const known = ['wave','nod','bow','point','walk','idle'];
    const gesture = known.includes(this.gesture) ? this.gesture : '';
    this.pose = this.sample || (moving ? 'walk' : gesture || (this.speaking ? 'speaking' : 'idle'));
    this.caption.textContent = 'Estimate · ' + this.pose;
    this.detail.textContent = this.sample ? 'Sample only · no VR output' :
      this.demo ? 'Simulated intent · no VR feedback' : this.label;
    if (!this.canvas.clientWidth || !this.canvas.clientHeight) return;
    this.draw();
    if (this.paused || !['wave','nod','bow','point','walk','speaking'].includes(this.pose)) return;
    let last = performance.now();
    const animate = now => {
      if (now-last >= 32) {
        this.time += Math.min(0.1,(now-last)/1000);
        last = now;
        this.draw();
      }
      this.frame = requestAnimationFrame(animate);
    };
    this.frame = requestAnimationFrame(animate);
  }

  draw() {
    const canvas = this.canvas, w=canvas.clientWidth, h=canvas.clientHeight;
    if (!w || !h) return;
    const dpr = Math.min(2,devicePixelRatio);
    if (canvas.width !== Math.round(w*dpr) || canvas.height !== Math.round(h*dpr)) {
      canvas.width = Math.round(w*dpr);
      canvas.height = Math.round(h*dpr);
    }
    const c = canvas.getContext('2d');
    c.setTransform(dpr,0,0,dpr,0,0);
    c.clearRect(0,0,w,h);
    const t=this.time, pose=this.pose, sin=Math.sin, cos=Math.cos;
    const orange='#ffa369', pale='#b6c9e2', blue='#70dcd9';
    const [forward,strafe,turn] = (this.sample || !this.move.some(Boolean)) ? [1,0,0] : this.move;
    const walking=pose==='walk', wave=pose==='wave', point=pose==='point';
    const stride=walking ? sin(t*5)*Math.max(Math.abs(forward),Math.abs(strafe)) : 0;
    const yaw=(this.side ? 1.25 : -0.14) + turn*0.8;
    const scale=Math.min(h/2.24,w/2.12);
    function project([x,y,z],angle=yaw) {
      const depth=x*sin(angle)+z*cos(angle);
      return [w/2+scale*(x*cos(angle)-z*sin(angle)),h*.91-scale*(y-depth*.19)];
    }
    c.lineCap='round';
    function line(a,b,color,width=1){
      c.beginPath(); c.moveTo(...a); c.lineTo(...b);
      c.lineWidth=width; c.strokeStyle=color; c.stroke();
    }
    function dot(a,r,color){
      c.beginPath(); c.arc(...a,r,0,2*Math.PI); c.fillStyle=color; c.fill();
    }
    for (let i=-10;i<=10;i++) {
      const d=i*.2;
      line(project([d,0,-2],-.35),project([d,0,2],-.35),'#24303f');
      line(project([-2,0,d],-.35),project([2,0,d],-.35),'#24303f');
    }
    const joints=[];
    function bone(a,b,color=pale) {
      const p=project(a),q=project(b);
      line(p,q,color,Math.max(2,scale*.024));
      joints.push([p,color],[q,color]);
    }
    // Fixed-length limb segments. Pose values are illustrative, not VR calibration.
    function offset([x,y,z],dx,dy,dz){return [x+dx,y+dy,z+dz]}
    const bob=walking ? .035*stride*stride : 0;
    const hip=[0,.94-bob,0];
    const lean=pose==='bow'?.55+.42*cos(t*2.7):0;
    const neck=offset(hip,0,.56*cos(lean),.56*sin(lean));
    const pitch = pose==='nod' ? .25+.24*cos(5*t) :
      pose==='speaking' ? lean + this.headRpy[1] + .08*sin(t*3.1)*(.3+this.weight) :
      this.thinking ? -.08 : lean;
    const head = offset(neck, pose==='speaking' ? this.headRpy[0]*.14 : this.thinking ? .04 : 0, .17*cos(pitch), .17*sin(pitch));
    bone(hip,neck,pose==='bow'?orange:pale);
    bone(neck,head,pose==='nod'?orange:pale);
    for(const side of [-1,1]){
      const waist=offset(hip,side*.11,0,0);
      // Set ankle targets on a stride ellipse and solve each knee as
      // the forward intersection of two equal-length leg segments.
      const step=walking ? side*sin(t*5) : 0;
      const lift=walking ? Math.max(0,side*cos(t*5)) : 0;
      const dx=side*.035+.19*step*strafe;
      const dz=.20*step*forward;
      const dy=-.85+bob+.13*lift;
      const ankle=offset(waist,dx,dy,dz);
      const bend=Math.sqrt(Math.max(0,.44**2-(dx*dx+dy*dy+dz*dz)/4));
      const norm=Math.hypot(dy,dz);
      const knee=offset(waist,dx/2,dy/2+bend*dz/norm,dz/2-bend*dy/norm);
      const leg=walking?orange:pale;
      bone(hip,waist);bone(waist,knee,leg);bone(knee,ankle,leg);
      bone(ankle,offset(ankle,side*.02,-.045,.14),leg);
      const shoulder=offset(neck,side*.205,-.04,0);
      bone(neck,shoulder);
      line(project(shoulder),project(waist),'#425367',1.3);
      const active=side===-1&&(wave||point);
      const speakArm = pose==='speaking';
      const amp = Math.min(1, .35 + this.weight*.65);
      const phase = side===-1 ? t*2.4 : t*2.4 + 2.2;
      const upper=active?(wave?1.36:1.48):speakArm?(.30+.28*amp*(.5+.5*sin(phase))):.28;
      const lower=active?(wave?3.1+.44*sin(t*6):1.64):speakArm?(.65+.85*amp*(.5+.5*sin(phase-.4))):.19;
      const swing=active?.25:walking?-.48*step*forward:speakArm?(.14*amp*cos(phase)):0;
      const arm=(joint,len,a,b)=>offset(joint,side*len*sin(a)*cos(b),-len*cos(a)*cos(b),len*sin(b));
      const elbow=arm(shoulder,.32,upper,swing);
      const wrist=arm(elbow,.285,lower,swing+.16);
      const color=active?orange:pale;
      bone(shoulder,elbow,color);bone(elbow,wrist,color);
      const palm=arm(wrist,.09,lower,swing);
      bone(wrist,palm,color);
      if(active)for(let i=-2;i<=2;i++){
        line(project(palm),project(arm(palm,point&&i!==0?.025:.08,lower+i*.22,swing)),orange,2);
      }
    }
    for(const [p,color] of joints){dot(p,scale*.037,color);dot(p,scale*.021,'#152332')}
    const center=project(head);
    dot(center,scale*.119,pose==='nod'?orange:pale);
    dot(center,scale*.104,'#263a50');
    const [gx,gy]=this.gaze;
    const look=offset(head,gx*.09,gy*.08-.07*sin(pitch),.10);
    line(project(offset(look,-.04,0,0)),project(offset(look,.04,0,0)),blue,4);
    if(this.speaking)dot(project(offset(look,0,-.046,0)),scale*(.012+.015*Math.max(this.weight, Math.abs(sin(t*10)))),orange);
    if(!this.sample)for(const tracker of this.trackers.values()){
      const p=project(tracker.pos);
      c.strokeStyle=blue;c.lineWidth=2;c.strokeRect(p[0]-5,p[1]-5,10,10);
      c.fillStyle=blue;c.font='12px monospace';c.fillText(tracker.slot,p[0]+9,p[1]);
    }
  }
}
customElements.define('motion-preview', MotionPreview);
